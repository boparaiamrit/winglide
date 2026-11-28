//! Seamless Cross-Laptop Folder & Multi-File Beam Engine for WinGlide (100% Pure Rust, Zero Third-Party Apps):
//! 1. Recursive folder-tree & multi-file manifest builder (skips symlinks/junctions, preserves empty dirs).
//! 2. Path-traversal & Windows filename sanitizer + non-destructive `.winglide-part` staging & `(2)` collision rename.
//! 3. Win32 `CF_HDROP` (`Ctrl+C` -> `Ctrl+V` folders/files across laptops) read & write helpers.
//! 4. Native Windows 10/11 Action Center Tray Notification (`Shell_NotifyIconW` `NIF_INFO`) & `IFileOpenDialog` pickers.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const BEAM_CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_BEAM_TOTAL_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB per drop
pub const MAX_CLIPBOARD_FILES_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB auto-sync on Ctrl+C

#[derive(Clone, Debug)]
pub enum ManifestItem {
    Dir { rel_path: String },
    File { rel_path: String, abs_path: PathBuf, size: u64 },
}

#[derive(Clone, Debug)]
pub struct BeamManifest {
    pub title: String,
    pub is_folder: bool,
    pub file_count: u32,
    pub total_bytes: u64,
    pub items: Vec<ManifestItem>,
}

#[derive(Clone, Debug)]
pub struct TransferProgressView {
    pub transfer_id: u64,
    pub peer_name: String,
    pub title: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub file_count: u32,
    pub sending: bool,
}

#[derive(Clone, Debug)]
pub struct CompletedTransferView {
    pub transfer_id: u64,
    pub peer_name: String,
    pub title: String,
    pub file_count: u32,
    pub total_bytes: u64,
    pub is_folder: bool,
    pub sent_by_me: bool,
    pub primary_path: PathBuf,
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Sanitize a single path segment for Windows NTFS safety (blocks `..`, `:`, control chars, reserved names).
pub fn sanitize_segment(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    let cleaned: String = trimmed
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(180)
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return None;
    }
    let stem_upper = cleaned
        .split('.')
        .next()
        .unwrap_or(&cleaned)
        .to_ascii_uppercase();
    let is_reserved = matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        Some(format!("_{cleaned}"))
    } else {
        Some(cleaned)
    }
}

/// Convert a relative forward-slash wire path into a verified safe relative `PathBuf`.
pub fn sanitize_rel_path(rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.len() > 1024 {
        return None;
    }
    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for part in rel.split(['/', '\\']) {
        if part.is_empty() {
            continue;
        }
        if part == ".." || part == "." || part.contains(':') {
            return None;
        }
        let clean = sanitize_segment(part)?;
        out.push(clean);
        depth += 1;
        if depth > 48 {
            return None;
        }
    }
    if depth == 0 {
        None
    } else {
        Some(out)
    }
}

/// Choose a non-colliding path inside `dest_dir` (`"Folder"` -> `"Folder (2)"`, `"report.pdf"` -> `"report (2).pdf"`).
pub fn unique_dest_path(dest_dir: &Path, desired_name: &str, is_dir: bool) -> PathBuf {
    let safe_name = sanitize_segment(desired_name).unwrap_or_else(|| "Received-Item".into());
    let first = dest_dir.join(&safe_name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = if is_dir {
        (safe_name.as_str(), "")
    } else {
        match safe_name.rfind('.') {
            Some(idx) if idx > 0 => (&safe_name[..idx], &safe_name[idx..]),
            _ => (safe_name.as_str(), ""),
        }
    };
    for n in 2..1000 {
        let candidate = dest_dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dest_dir.join(format!("{stem}-{}{ext}", crate::config::unix_now()))
}

/// Build a complete recursive manifest for one or more dropped/selected folders & files.
pub fn collect_beam_manifest(roots: &[PathBuf], max_bytes: u64) -> Result<BeamManifest, String> {
    if roots.is_empty() {
        return Err("No files or folders selected".into());
    }
    let mut items = Vec::new();
    let mut file_count: u32 = 0;
    let mut total_bytes: u64 = 0;
    let mut used_root_names: Vec<String> = Vec::new();
    let mut any_folder = false;

    for root in roots {
        let meta = fs::symlink_metadata(root)
            .map_err(|e| format!("Cannot read '{}': {e}", root.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let raw_name = root
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Shared-Folder".into());
        let mut base_name = sanitize_segment(&raw_name).unwrap_or_else(|| "Shared-Item".into());
        if used_root_names.contains(&base_name) {
            let mut k = 2usize;
            while used_root_names.contains(&format!("{base_name}_{k}")) {
                k += 1;
            }
            base_name = format!("{base_name}_{k}");
        }
        used_root_names.push(base_name.clone());

        if meta.is_dir() {
            any_folder = true;
            walk_dir_into(
                root,
                &base_name,
                max_bytes,
                &mut items,
                &mut file_count,
                &mut total_bytes,
            )?;
        } else if meta.is_file() {
            let sz = meta.len();
            total_bytes = total_bytes.saturating_add(sz);
            if total_bytes > max_bytes {
                return Err(format!(
                    "Selection exceeds {} limit ({})",
                    format_bytes(max_bytes),
                    format_bytes(total_bytes)
                ));
            }
            file_count = file_count.saturating_add(1);
            items.push(ManifestItem::File {
                rel_path: base_name,
                abs_path: root.clone(),
                size: sz,
            });
        }
    }

    if items.is_empty() {
        return Err("Nothing transferable found in selection".into());
    }

    let title = if used_root_names.len() == 1 {
        used_root_names[0].clone()
    } else {
        format!("{} ({} items)", used_root_names[0], used_root_names.len())
    };
    let is_folder = any_folder || used_root_names.len() > 1;

    Ok(BeamManifest {
        title,
        is_folder,
        file_count,
        total_bytes,
        items,
    })
}

fn walk_dir_into(
    dir: &Path,
    rel_prefix: &str,
    max_bytes: u64,
    items: &mut Vec<ManifestItem>,
    file_count: &mut u32,
    total_bytes: &mut u64,
) -> Result<(), String> {
    items.push(ManifestItem::Dir {
        rel_path: rel_prefix.to_string(),
    });
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Cannot read folder '{}': {e}", dir.display()))?;
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(seg) = path
            .file_name()
            .and_then(|n| sanitize_segment(&n.to_string_lossy()))
        else {
            continue;
        };
        let child_rel = format!("{rel_prefix}/{seg}");
        if meta.is_dir() {
            walk_dir_into(&path, &child_rel, max_bytes, items, file_count, total_bytes)?;
        } else if meta.is_file() {
            let sz = meta.len();
            *total_bytes = total_bytes.saturating_add(sz);
            if *total_bytes > max_bytes {
                return Err(format!(
                    "Folder exceeds {} limit",
                    format_bytes(max_bytes)
                ));
            }
            *file_count = file_count.saturating_add(1);
            items.push(ManifestItem::File {
                rel_path: child_rel,
                abs_path: path,
                size: sz,
            });
        }
    }
    Ok(())
}

// =========================================================================
// Receiver Staging State Machine (Atomic `.winglide-staging-<id>` Commit)
// =========================================================================

struct ActiveReceive {
    peer_name: String,
    title: String,
    file_count: u32,
    total_bytes: u64,
    received_bytes: u64,
    is_folder: bool,
    is_clipboard: bool,
    staging_dir: PathBuf,
    final_parent_dir: PathBuf,
    open_file: Option<(PathBuf, File)>,
}

#[derive(Default)]
pub struct BeamReceiverHub {
    active: BTreeMap<(String, u64), ActiveReceive>,
}

impl BeamReceiverHub {
    #[allow(clippy::too_many_arguments)]
    pub fn start_receive(
        &mut self,
        peer_id: &str,
        transfer_id: u64,
        from_name: String,
        title: String,
        file_count: u32,
        total_bytes: u64,
        is_folder: bool,
        is_clipboard: bool,
        dest_dir: &Path,
    ) -> Result<TransferProgressView, String> {
        if total_bytes > MAX_BEAM_TOTAL_BYTES {
            return Err("Incoming transfer exceeds 1 GB safety limit".into());
        }
        let final_parent_dir = if is_clipboard {
            let cb_dir = crate::config::data_dir()
                .join("clipboard-files")
                .join(format!("cb-{transfer_id}"));
            let _ = fs::remove_dir_all(&cb_dir);
            fs::create_dir_all(&cb_dir).map_err(|e| e.to_string())?;
            cb_dir
        } else {
            fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
            dest_dir.to_path_buf()
        };

        let staging_dir = final_parent_dir.join(format!(".winglide-part-{transfer_id}"));
        let _ = fs::remove_dir_all(&staging_dir);
        fs::create_dir_all(&staging_dir).map_err(|e| e.to_string())?;

        let prog = TransferProgressView {
            transfer_id,
            peer_name: from_name.clone(),
            title: title.clone(),
            done_bytes: 0,
            total_bytes,
            file_count,
            sending: false,
        };
        self.active.insert(
            (peer_id.to_string(), transfer_id),
            ActiveReceive {
                peer_name: from_name,
                title,
                file_count,
                total_bytes,
                received_bytes: 0,
                is_folder,
                is_clipboard,
                staging_dir,
                final_parent_dir,
                open_file: None,
            },
        );
        Ok(prog)
    }

    pub fn make_dir(&mut self, peer_id: &str, transfer_id: u64, rel_path: &str) {
        let Some(rx) = self.active.get_mut(&(peer_id.to_string(), transfer_id)) else {
            return;
        };
        let Some(clean) = sanitize_rel_path(rel_path) else {
            return;
        };
        let _ = fs::create_dir_all(rx.staging_dir.join(clean));
    }

    pub fn write_chunk(
        &mut self,
        peer_id: &str,
        transfer_id: u64,
        rel_path: &str,
        data: &[u8],
    ) -> Option<TransferProgressView> {
        let key = (peer_id.to_string(), transfer_id);
        let rx = self.active.get_mut(&key)?;
        let clean = sanitize_rel_path(rel_path)?;
        if rx.received_bytes.saturating_add(data.len() as u64) > MAX_BEAM_TOTAL_BYTES + 1024 {
            let sd = rx.staging_dir.clone();
            self.active.remove(&key);
            let _ = fs::remove_dir_all(sd);
            return None;
        }
        let target_path = rx.staging_dir.join(clean);
        if let Some(parent) = target_path.parent() {
            let _ = fs::create_dir_all(parent);
        }

        let reuse = rx
            .open_file
            .as_ref()
            .is_some_and(|(p, _)| p == &target_path);
        if !reuse {
            rx.open_file = None;
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&target_path)
                .ok()?;
            rx.open_file = Some((target_path, f));
        }
        if !data.is_empty()
            && let Some((_, ref mut f)) = rx.open_file
        {
            if f.write_all(data).is_err() {
                return None;
            }
            rx.received_bytes = rx.received_bytes.saturating_add(data.len() as u64);
        }
        Some(TransferProgressView {
            transfer_id,
            peer_name: rx.peer_name.clone(),
            title: rx.title.clone(),
            done_bytes: rx.received_bytes,
            total_bytes: rx.total_bytes,
            file_count: rx.file_count,
            sending: false,
        })
    }

    pub fn finish_receive(
        &mut self,
        peer_id: &str,
        transfer_id: u64,
    ) -> Option<(CompletedTransferView, Vec<PathBuf>, bool)> {
        let mut rx = self.active.remove(&(peer_id.to_string(), transfer_id))?;
        rx.open_file = None; // Flush & close handle before rename!

        let mut committed_paths = Vec::new();
        if let Ok(entries) = fs::read_dir(&rx.staging_dir) {
            for e in entries.flatten() {
                let src = e.path();
                let Ok(meta) = fs::metadata(&src) else {
                    continue;
                };
                let name = e.file_name().to_string_lossy().to_string();
                let dst = unique_dest_path(&rx.final_parent_dir, &name, meta.is_dir());
                if fs::rename(&src, &dst).is_ok() {
                    committed_paths.push(dst);
                }
            }
        }
        let _ = fs::remove_dir_all(&rx.staging_dir);

        let primary_path = committed_paths
            .first()
            .cloned()
            .unwrap_or(rx.final_parent_dir);

        Some((
            CompletedTransferView {
                transfer_id,
                peer_name: rx.peer_name,
                title: rx.title,
                file_count: rx.file_count,
                total_bytes: rx.received_bytes.max(rx.total_bytes),
                is_folder: rx.is_folder,
                sent_by_me: false,
                primary_path,
            },
            committed_paths,
            rx.is_clipboard,
        ))
    }

    pub fn cancel_peer(&mut self, peer_id: &str) {
        let keys: Vec<(String, u64)> = self
            .active
            .keys()
            .filter(|(p, _)| p == peer_id)
            .cloned()
            .collect();
        for k in keys {
            if let Some(mut rx) = self.active.remove(&k) {
                rx.open_file = None;
                let _ = fs::remove_dir_all(&rx.staging_dir);
            }
        }
    }
}

// =========================================================================
// Win32 `CF_HDROP` Clipboard File/Folder Read & Write (`Ctrl+C` <-> `Ctrl+V`)
// =========================================================================

#[cfg(windows)]
pub fn read_clipboard_hdrop() -> Vec<PathBuf> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

    const CF_HDROP: u32 = 15;
    let mut out = Vec::new();
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP) == 0 {
            return out;
        }
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return out;
        }
        let handle = GetClipboardData(CF_HDROP);
        if !handle.is_null() {
            let hdrop = handle as HDROP;
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
            for i in 0..count.min(128) {
                let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
                if (1..=2048).contains(&len) {
                    let mut buf = vec![0u16; len as usize + 1];
                    let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                    if got > 0 {
                        let p = PathBuf::from(String::from_utf16_lossy(&buf[..got as usize]));
                        if p.exists() {
                            out.push(p);
                        }
                    }
                }
            }
        }
        CloseClipboard();
    }
    out
}

#[cfg(not(windows))]
pub fn read_clipboard_hdrop() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(windows)]
pub fn write_clipboard_hdrop(paths: &[PathBuf]) -> bool {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows_sys::Win32::UI::Shell::DROPFILES;

    const CF_HDROP: u32 = 15;
    if paths.is_empty() {
        return false;
    }

    let mut wide_list: Vec<u16> = Vec::new();
    for p in paths {
        let s = p.to_string_lossy();
        wide_list.extend(s.encode_utf16());
        wide_list.push(0);
    }
    wide_list.push(0); // Double-NUL terminator required by DROPFILES!

    let header_bytes = std::mem::size_of::<DROPFILES>();
    let total_bytes = header_bytes + wide_list.len() * 2;

    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, total_bytes);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            CloseClipboard();
            return false;
        }
        let df = DROPFILES {
            pFiles: header_bytes as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: 0,
            fWide: 1,
        };
        std::ptr::copy_nonoverlapping(&df as *const DROPFILES as *const u8, ptr, header_bytes);
        std::ptr::copy_nonoverlapping(
            wide_list.as_ptr() as *const u8,
            ptr.add(header_bytes),
            wide_list.len() * 2,
        );
        GlobalUnlock(hmem);
        let ok = !SetClipboardData(CF_HDROP, hmem).is_null();
        CloseClipboard();
        ok
    }
}

#[cfg(not(windows))]
pub fn write_clipboard_hdrop(_paths: &[PathBuf]) -> bool {
    false
}

pub fn hash_path_list(paths: &[PathBuf]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in paths {
        for b in p.to_string_lossy().as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        if let Ok(m) = fs::metadata(p) {
            for b in m.len().to_le_bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    h
}

// =========================================================================
// Native Windows 10/11 Action Center Notification & Folder Picker Dialog
// =========================================================================

#[cfg(windows)]
pub fn show_windows_tray_notification(title: &str, body: &str) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::Shell::{
        NIF_INFO, NIIF_INFO, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId,
    };

    unsafe extern "system" fn find_tray_hwnd(hwnd: HWND, out_ptr: LPARAM) -> i32 {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == std::process::id() {
                let mut cls = [0u16; 32];
                let n = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
                if n > 0 && String::from_utf16_lossy(&cls[..n as usize]) == "tray_icon_app" {
                    *(out_ptr as *mut HWND) = hwnd;
                    return 0;
                }
            }
            1
        }
    }

    unsafe {
        let mut tray_hwnd: HWND = std::ptr::null_mut();
        EnumWindows(Some(find_tray_hwnd), &mut tray_hwnd as *mut HWND as LPARAM);
        if tray_hwnd.is_null() {
            return;
        }
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = tray_hwnd;
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;

        for (i, u) in title.encode_utf16().take(62).enumerate() {
            nid.szInfoTitle[i] = u;
        }
        for (i, u) in body.encode_utf16().take(250).enumerate() {
            nid.szInfo[i] = u;
        }

        for uid in [1u32, 0u32, 2u32] {
            nid.uID = uid;
            if Shell_NotifyIconW(NIM_MODIFY, &nid) != 0 {
                break;
            }
        }
    }
}

#[cfg(not(windows))]
pub fn show_windows_tray_notification(_title: &str, _body: &str) {}

/// Open modern Windows 11 Explorer Folder Picker (`IFileOpenDialog` `FOS_PICKFOLDERS`) on an STA thread.
#[cfg(windows)]
pub fn spawn_pick_folder_dialog<F>(on_picked: F)
where
    F: FnOnce(PathBuf) + Send + 'static,
{
    std::thread::spawn(move || {
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        };
        use windows::Win32::UI::Shell::{
            FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
            SIGDN_FILESYSPATH,
        };

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if let Ok(dlg) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                && let Ok(opts) = dlg.GetOptions()
                && dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).is_ok()
                && dlg.Show(None).is_ok()
                && let Ok(item) = dlg.GetResult()
                && let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH)
            {
                let path_str = pwstr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pwstr.0 as *const _));
                if !path_str.is_empty() {
                    on_picked(PathBuf::from(path_str));
                }
            }
            CoUninitialize();
        }
    });
}

#[cfg(not(windows))]
pub fn spawn_pick_folder_dialog<F>(_on_picked: F)
where
    F: FnOnce(PathBuf) + Send + 'static,
{
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_manifest_sanitization_and_atomic_staging_roundtrip() {
        // 1. Path traversal & ADS attacks MUST be rejected
        assert!(sanitize_rel_path("../Windows/System32/cmd.exe").is_none());
        assert!(sanitize_rel_path("folder/../../secret.txt").is_none());
        assert!(sanitize_rel_path("C:/evil.exe").is_none());
        assert_eq!(
            sanitize_rel_path("Project/sub/notes.md").unwrap(),
            PathBuf::from("Project").join("sub").join("notes.md")
        );

        // 2. Full nested directory (with empty subfolder + collision on destination) roundtrip
        let base = std::env::temp_dir().join(format!(
            "winglide-beam-test-{}",
            crate::crypto::generate_pair_id()
        ));
        let src_folder = base.join("src").join("Design-Kit");
        let dst_desktop = base.join("dst-desktop");
        fs::create_dir_all(src_folder.join("icons")).unwrap();
        fs::create_dir_all(src_folder.join("empty-scaffold")).unwrap();
        fs::write(src_folder.join("README.txt"), b"hello winglide folder beam").unwrap();
        fs::write(src_folder.join("icons").join("logo.svg"), vec![0x42u8; 90_000]).unwrap();

        // Pre-create `Design-Kit` on `dst_desktop` to verify non-destructive `Design-Kit (2)` rename!
        fs::create_dir_all(dst_desktop.join("Design-Kit")).unwrap();
        fs::write(dst_desktop.join("Design-Kit").join("keep.txt"), b"existing").unwrap();

        let manifest =
            collect_beam_manifest(&[src_folder.clone()], MAX_BEAM_TOTAL_BYTES).expect("manifest");
        assert!(manifest.is_folder);
        assert_eq!(manifest.file_count, 2);

        let mut hub = BeamReceiverHub::default();
        hub.start_receive(
            "peer-1",
            77,
            "Zephyrus-Center".into(),
            manifest.title.clone(),
            manifest.file_count,
            manifest.total_bytes,
            manifest.is_folder,
            false,
            &dst_desktop,
        )
        .unwrap();

        for item in &manifest.items {
            match item {
                ManifestItem::Dir { rel_path } => hub.make_dir("peer-1", 77, rel_path),
                ManifestItem::File {
                    rel_path, abs_path, ..
                } => {
                    let bytes = fs::read(abs_path).unwrap();
                    for chunk in bytes.chunks(BEAM_CHUNK_BYTES) {
                        assert!(hub.write_chunk("peer-1", 77, rel_path, chunk).is_some());
                    }
                }
            }
        }

        let (done, committed, is_cb) = hub.finish_receive("peer-1", 77).expect("finish");
        assert!(!is_cb);
        assert_eq!(committed.len(), 1);
        assert_eq!(done.primary_path, dst_desktop.join("Design-Kit (2)"));
        assert!(dst_desktop.join("Design-Kit").join("keep.txt").exists());
        assert!(done.primary_path.join("empty-scaffold").is_dir());
        assert_eq!(
            fs::read(done.primary_path.join("README.txt")).unwrap(),
            b"hello winglide folder beam"
        );
        assert_eq!(
            fs::read(done.primary_path.join("icons").join("logo.svg"))
                .unwrap()
                .len(),
            90_000
        );

        let _ = fs::remove_dir_all(&base);
    }
}
