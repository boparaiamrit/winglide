//! WinGlide Windows 11 Media Foundation Virtual Camera COM Server (`winglide_vcam.dll`).
//!
//! Loaded in-process by Windows 11 Camera Frame Server (`svchost.exe`) when `winglide.exe`
//! registers `"WinGlide Camera (<Laptop>)"` via `MFCreateVirtualCamera`.
//! Zero kernel drivers needed — works natively in Zoom, Teams, Google Meet, Chrome, Edge,
//! Discord, OBS, and the Windows Camera app.

#![cfg(windows)]

mod shm;

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_INVALIDARG, E_POINTER, HMODULE, S_FALSE,
    S_OK,
};
use windows::Win32::Media::KernelStreaming::{IKsControl, IKsControl_Impl, KSIDENTIFIER};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFActivate_Impl, IMFAsyncCallback, IMFAsyncResult, IMFAttributes,
    IMFAttributes_Impl, IMFGetService, IMFGetService_Impl, IMFMediaEvent, IMFMediaEventGenerator,
    IMFMediaEventGenerator_Impl, IMFMediaEventQueue, IMFMediaSource, IMFMediaSource_Impl,
    IMFMediaSourceEx, IMFMediaSourceEx_Impl, IMFMediaStream, IMFMediaStream_Impl,
    IMFMediaStream2, IMFMediaStream2_Impl, IMFMediaType, IMFPresentationDescriptor,
    IMFStreamDescriptor, MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MEMediaSample, MENewStream,
    MESourceStarted, MESourceStopped, MEStreamStarted, MEStreamStopped, MEUpdatedStream,
    MF_ATTRIBUTE_TYPE, MF_ATTRIBUTES_MATCH_TYPE, MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
    MF_DEVICESTREAM_FRAMESERVER_SHARED, MF_DEVICESTREAM_STREAM_CATEGORY, MF_DEVICESTREAM_STREAM_ID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_DEFAULT_STRIDE, MF_MT_FIXED_SIZE_SAMPLES,
    MF_MT_FRAME_RATE, MF_MT_FRAME_RATE_RANGE_MAX, MF_MT_FRAME_RATE_RANGE_MIN, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SAMPLE_SIZE,
    MF_MT_SUBTYPE, MF_STREAM_STATE, MF_STREAM_STATE_PAUSED, MF_STREAM_STATE_RUNNING,
    MF_STREAM_STATE_STOPPED, MFCreate2DMediaBuffer, MFCreateAttributes, MFCreateEventQueue,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreatePresentationDescriptor, MFCreateSample,
    MFCreateStreamDescriptor, MFFrameSourceTypes_Color, MFGetSystemTime, MFMEDIASOURCE_IS_LIVE,
    MFMediaType_Video, MFSampleExtension_Token, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_WRITE, REG_SZ, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
};
use windows_core::{
    BOOL, GUID, HRESULT, IUnknown, IUnknownImpl, Interface, PCWSTR, PWSTR, Ref, Result as WinResult,
    implement,
};

/// Unique COM CLSID for WinGlide's Media Foundation Virtual Camera Media Source Activator.
pub const CLSID_WINGLIDE_VCAM: GUID = GUID::from_u128(0x8e4c7a93_4f29_4d9e_a510_7b6e2c4d89f2);
const CLSID_STR: &str = "{8E4C7A93-4F29-4D9E-A510-7B6E2C4D89F2}";

const PINNAME_VIDEO_CAPTURE: GUID = GUID::from_u128(0xfb6c4281_0353_11d1_905f_0000c0cc16ba);
const MF_PROPERTY_HANDLER_SERVICE: GUID = GUID::from_u128(0xa3face02_32b8_41dd_90e7_5ffcef7003c3);

const MF_E_SHUTDOWN: HRESULT = HRESULT(0xC00D_3E85u32 as i32);
const MF_E_INVALID_STATE_TRANSITION: HRESULT = HRESULT(0xC00D_3E9Au32 as i32);
const MF_E_UNSUPPORTED_SERVICE: HRESULT = HRESULT(0xC00D_36BAu32 as i32);
const MF_E_INVALIDSTREAMNUMBER: HRESULT = HRESULT(0xC00D_36B3u32 as i32);
const E_PROP_SET_UNSUPPORTED: HRESULT = HRESULT(0x8007_0492u32 as i32); // ERROR_SET_NOT_FOUND

static DLL_HMODULE: AtomicIsize = AtomicIsize::new(0);
static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// =========================================================================
// DLL Entry Points (COM In-Proc Server)
// =========================================================================

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(
    hinst: HMODULE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    if reason == 1 {
        // DLL_PROCESS_ATTACH
        DLL_HMODULE.store(hinst.0 as isize, Ordering::SeqCst);
    }
    BOOL(1)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || rclsid.is_null() || riid.is_null() {
        return E_POINTER;
    }
    unsafe { *ppv = std::ptr::null_mut() };
    let clsid = unsafe { *rclsid };
    if clsid != CLSID_WINGLIDE_VCAM {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = CamClassFactory.into();
    unsafe { factory.query(&*riid, ppv) }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    let mut path_buf = [0u16; 1024];
    let hmod = HMODULE(DLL_HMODULE.load(Ordering::Acquire) as *mut c_void);
    let len = unsafe { GetModuleFileNameW(Some(hmod), &mut path_buf) } as usize;
    if len == 0 {
        return windows::Win32::Foundation::E_FAIL;
    }
    let dll_path = String::from_utf16_lossy(&path_buf[..len]);
    let subkey = format!(r"SOFTWARE\Classes\CLSID\{CLSID_STR}\InprocServer32");
    let clsid_key = format!(r"SOFTWARE\Classes\CLSID\{CLSID_STR}");
    if let Err(e) = set_reg_sz(&clsid_key, None, "WinGlide Virtual Camera Source") {
        return e;
    }
    if let Err(e) = set_reg_sz(&subkey, None, &dll_path) {
        return e;
    }
    if let Err(e) = set_reg_sz(&subkey, Some("ThreadingModel"), "Both") {
        return e;
    }
    S_OK
}

#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    let clsid_key = wide_z(&format!(r"SOFTWARE\Classes\CLSID\{CLSID_STR}"));
    unsafe {
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(clsid_key.as_ptr()));
    }
    S_OK
}

fn set_reg_sz(subkey: &str, name: Option<&str>, val: &str) -> Result<(), HRESULT> {
    let sub_w = wide_z(subkey);
    let val_w = wide_z(val);
    let name_w = name.map(wide_z);
    unsafe {
        let mut hkey = Default::default();
        let st = RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            PCWSTR::null(),
            Default::default(),
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if st.is_err() {
            return Err(st.to_hresult());
        }
        let bytes = std::slice::from_raw_parts(
            val_w.as_ptr() as *const u8,
            val_w.len() * std::mem::size_of::<u16>(),
        );
        let st2 = RegSetValueExW(
            hkey,
            name_w
                .as_ref()
                .map(|w| PCWSTR(w.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            Some(0),
            REG_SZ,
            Some(bytes),
        );
        let _ = windows::Win32::System::Registry::RegCloseKey(hkey);
        if st2.is_err() {
            return Err(st2.to_hresult());
        }
    }
    Ok(())
}

// =========================================================================
// IClassFactory -> creates CamActivator (IMFActivate)
// =========================================================================

#[implement(IClassFactory)]
struct CamClassFactory;

impl IClassFactory_Impl for CamClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Ref<'_, IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> WinResult<()> {
        if ppvobject.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *ppvobject = std::ptr::null_mut() };
        if punkouter.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let activator = CamActivator::new()?;
        let iface: IMFActivate = activator.into();
        let hr = unsafe { iface.query(&*riid, ppvobject) };
        if hr.is_ok() { Ok(()) } else { Err(hr.into()) }
    }

    fn LockServer(&self, flock: BOOL) -> WinResult<()> {
        if flock.as_bool() {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        } else {
            LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        }
        Ok(())
    }
}

// =========================================================================
// CamActivator (IMFActivate + IMFAttributes)
// =========================================================================

#[implement(IMFActivate, IMFAttributes)]
struct CamActivator {
    attrs: IMFAttributes,
    source: Mutex<Option<IMFMediaSourceEx>>,
}

impl CamActivator {
    fn new() -> WinResult<Self> {
        let mut attrs = None;
        unsafe { MFCreateAttributes(&mut attrs, 4)? };
        let attrs = attrs.ok_or_else(|| windows_core::Error::from(E_POINTER))?;
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        Ok(Self {
            attrs,
            source: Mutex::new(None),
        })
    }
}

impl Drop for CamActivator {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

impl IMFActivate_Impl for CamActivator_Impl {
    fn ActivateObject(&self, riid: *const GUID, ppv: *mut *mut c_void) -> WinResult<()> {
        if riid.is_null() || ppv.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *ppv = std::ptr::null_mut() };
        let mut guard = self.source.lock().unwrap();
        let src = if let Some(existing) = guard.as_ref() {
            existing.clone()
        } else {
            let created = CamMediaSource::new()?;
            *guard = Some(created.clone());
            created
        };
        let hr = unsafe { src.query(&*riid, ppv) };
        if hr.is_ok() { Ok(()) } else { Err(hr.into()) }
    }

    fn ShutdownObject(&self) -> WinResult<()> {
        if let Some(src) = self.source.lock().unwrap().take() {
            unsafe {
                let _ = src.Shutdown();
            }
        }
        Ok(())
    }

    fn DetachObject(&self) -> WinResult<()> {
        *self.source.lock().unwrap() = None;
        Ok(())
    }
}

impl IMFAttributes_Impl for CamActivator_Impl {
    fn GetItem(&self, guidkey: *const GUID, pvalue: *mut PROPVARIANT) -> WinResult<()> {
        unsafe { self.attrs.GetItem(guidkey, Some(pvalue)) }
    }
    fn GetItemType(&self, guidkey: *const GUID) -> WinResult<MF_ATTRIBUTE_TYPE> {
        unsafe { self.attrs.GetItemType(guidkey) }
    }
    fn CompareItem(&self, guidkey: *const GUID, value: *const PROPVARIANT) -> WinResult<BOOL> {
        unsafe { self.attrs.CompareItem(guidkey, value) }
    }
    fn Compare(
        &self,
        ptheirs: Ref<'_, IMFAttributes>,
        matchtype: MF_ATTRIBUTES_MATCH_TYPE,
    ) -> WinResult<BOOL> {
        unsafe { self.attrs.Compare(ptheirs.as_ref(), matchtype) }
    }
    fn GetUINT32(&self, guidkey: *const GUID) -> WinResult<u32> {
        unsafe { self.attrs.GetUINT32(guidkey) }
    }
    fn GetUINT64(&self, guidkey: *const GUID) -> WinResult<u64> {
        unsafe { self.attrs.GetUINT64(guidkey) }
    }
    fn GetDouble(&self, guidkey: *const GUID) -> WinResult<f64> {
        unsafe { self.attrs.GetDouble(guidkey) }
    }
    fn GetGUID(&self, guidkey: *const GUID) -> WinResult<GUID> {
        unsafe { self.attrs.GetGUID(guidkey) }
    }
    fn GetStringLength(&self, guidkey: *const GUID) -> WinResult<u32> {
        unsafe { self.attrs.GetStringLength(guidkey) }
    }
    fn GetString(
        &self,
        guidkey: *const GUID,
        pwszvalue: PWSTR,
        cchbufsize: u32,
        pcchlength: *mut u32,
    ) -> WinResult<()> {
        unsafe {
            let slice = std::slice::from_raw_parts_mut(pwszvalue.0, cchbufsize as usize);
            self.attrs.GetString(guidkey, slice, Some(pcchlength))
        }
    }
    fn GetAllocatedString(
        &self,
        guidkey: *const GUID,
        ppwszvalue: *mut PWSTR,
        pcchlength: *mut u32,
    ) -> WinResult<()> {
        unsafe { self.attrs.GetAllocatedString(guidkey, ppwszvalue, pcchlength) }
    }
    fn GetBlobSize(&self, guidkey: *const GUID) -> WinResult<u32> {
        unsafe { self.attrs.GetBlobSize(guidkey) }
    }
    fn GetBlob(
        &self,
        guidkey: *const GUID,
        pbuf: *mut u8,
        cbbufsize: u32,
        pcbblobsize: *mut u32,
    ) -> WinResult<()> {
        unsafe {
            let slice = std::slice::from_raw_parts_mut(pbuf, cbbufsize as usize);
            self.attrs.GetBlob(guidkey, slice, Some(pcbblobsize))
        }
    }
    fn GetAllocatedBlob(
        &self,
        guidkey: *const GUID,
        ppbuf: *mut *mut u8,
        pcbsize: *mut u32,
    ) -> WinResult<()> {
        unsafe { self.attrs.GetAllocatedBlob(guidkey, ppbuf, pcbsize) }
    }
    fn GetUnknown(
        &self,
        guidkey: *const GUID,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> WinResult<()> {
        unsafe {
            if ppv.is_null() || riid.is_null() {
                return Err(E_POINTER.into());
            }
            let unk: IUnknown = self.attrs.GetUnknown(guidkey)?;
            let hr = unk.query(&*riid, ppv);
            if hr.is_ok() { Ok(()) } else { Err(hr.into()) }
        }
    }
    fn SetItem(&self, guidkey: *const GUID, value: *const PROPVARIANT) -> WinResult<()> {
        unsafe { self.attrs.SetItem(guidkey, value) }
    }
    fn DeleteItem(&self, guidkey: *const GUID) -> WinResult<()> {
        unsafe { self.attrs.DeleteItem(guidkey) }
    }
    fn DeleteAllItems(&self) -> WinResult<()> {
        unsafe { self.attrs.DeleteAllItems() }
    }
    fn SetUINT32(&self, guidkey: *const GUID, unvalue: u32) -> WinResult<()> {
        unsafe { self.attrs.SetUINT32(guidkey, unvalue) }
    }
    fn SetUINT64(&self, guidkey: *const GUID, unvalue: u64) -> WinResult<()> {
        unsafe { self.attrs.SetUINT64(guidkey, unvalue) }
    }
    fn SetDouble(&self, guidkey: *const GUID, fvalue: f64) -> WinResult<()> {
        unsafe { self.attrs.SetDouble(guidkey, fvalue) }
    }
    fn SetGUID(&self, guidkey: *const GUID, guidvalue: *const GUID) -> WinResult<()> {
        unsafe { self.attrs.SetGUID(guidkey, guidvalue) }
    }
    fn SetString(&self, guidkey: *const GUID, wszvalue: &PCWSTR) -> WinResult<()> {
        unsafe { self.attrs.SetString(guidkey, *wszvalue) }
    }
    fn SetBlob(&self, guidkey: *const GUID, pbuf: *const u8, cbbufsize: u32) -> WinResult<()> {
        unsafe {
            let slice = std::slice::from_raw_parts(pbuf, cbbufsize as usize);
            self.attrs.SetBlob(guidkey, slice)
        }
    }
    fn SetUnknown(&self, guidkey: *const GUID, punknown: Ref<'_, IUnknown>) -> WinResult<()> {
        unsafe { self.attrs.SetUnknown(guidkey, punknown.as_ref()) }
    }
    fn LockStore(&self) -> WinResult<()> {
        unsafe { self.attrs.LockStore() }
    }
    fn UnlockStore(&self) -> WinResult<()> {
        unsafe { self.attrs.UnlockStore() }
    }
    fn GetCount(&self) -> WinResult<u32> {
        unsafe { self.attrs.GetCount() }
    }
    fn GetItemByIndex(
        &self,
        unindex: u32,
        pguidkey: *mut GUID,
        pvalue: *mut PROPVARIANT,
    ) -> WinResult<()> {
        unsafe { self.attrs.GetItemByIndex(unindex, pguidkey, Some(pvalue)) }
    }
    fn CopyAllItems(&self, pdest: Ref<'_, IMFAttributes>) -> WinResult<()> {
        unsafe { self.attrs.CopyAllItems(pdest.as_ref()) }
    }
}

// =========================================================================
// Media Type & Stream Descriptor Builder (1280x720 @ 30fps NV12)
// =========================================================================

fn create_nv12_media_type() -> WinResult<IMFMediaType> {
    unsafe {
        let mt = MFCreateMediaType()?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(shm::FRAME_W, shm::FRAME_H))?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(30, 1))?;
        mt.SetUINT64(&MF_MT_FRAME_RATE_RANGE_MIN, pack_u64(15, 1))?;
        mt.SetUINT64(&MF_MT_FRAME_RATE_RANGE_MAX, pack_u64(30, 1))?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mt.SetUINT32(&MF_MT_DEFAULT_STRIDE, shm::FRAME_W)?;
        mt.SetUINT32(&MF_MT_SAMPLE_SIZE, shm::NV12_BYTES as u32)?;
        mt.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)?;
        mt.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        Ok(mt)
    }
}

fn configure_stream_attrs(attrs: &IMFAttributes) -> WinResult<()> {
    unsafe {
        attrs.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
        attrs.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
        attrs.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
        attrs.SetUINT32(
            &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
            MFFrameSourceTypes_Color.0 as u32,
        )?;
        Ok(())
    }
}

// =========================================================================
// CamMediaSource (IMFMediaSourceEx + IMFGetService + IKsControl)
// =========================================================================

struct SourceState {
    shutdown: bool,
    started_once: bool,
    stream: Option<CamStreamHandle>,
}

#[implement(
    IMFMediaSourceEx,
    IMFMediaSource,
    IMFMediaEventGenerator,
    IMFGetService,
    IKsControl
)]
struct CamMediaSource {
    queue: IMFMediaEventQueue,
    source_attrs: IMFAttributes,
    stream_attrs: IMFAttributes,
    pd: IMFPresentationDescriptor,
    state: Arc<Mutex<SourceState>>,
}

#[derive(Clone)]
struct CamStreamHandle {
    com: IMFMediaStream2,
    shared: Arc<Mutex<StreamInner>>,
}

impl CamMediaSource {
    fn new() -> WinResult<IMFMediaSourceEx> {
        unsafe {
            let queue = MFCreateEventQueue()?;
            let mut src_attrs = None;
            MFCreateAttributes(&mut src_attrs, 4)?;
            let source_attrs = src_attrs.ok_or_else(|| windows_core::Error::from(E_POINTER))?;
            source_attrs.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;

            let mut st_attrs = None;
            MFCreateAttributes(&mut st_attrs, 6)?;
            let stream_attrs = st_attrs.ok_or_else(|| windows_core::Error::from(E_POINTER))?;
            configure_stream_attrs(&stream_attrs)?;

            let mt = create_nv12_media_type()?;
            let sd = MFCreateStreamDescriptor(0, &[Some(mt.clone())])?;
            let handler = sd.GetMediaTypeHandler()?;
            handler.SetCurrentMediaType(&mt)?;
            let sd_attrs: IMFAttributes = sd.cast()?;
            configure_stream_attrs(&sd_attrs)?;

            let pd = MFCreatePresentationDescriptor(Some(&[Some(sd.clone())]))?;
            pd.SelectStream(0)?;

            let state = Arc::new(Mutex::new(SourceState {
                shutdown: false,
                started_once: false,
                stream: None,
            }));
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let source_obj: IMFMediaSourceEx = Self {
                queue,
                source_attrs,
                stream_attrs,
                pd,
                state: Arc::clone(&state),
            }
            .into();

            let stream_handle = CamMediaStream::new(&source_obj, sd)?;
            if let Ok(mut st) = state.lock() {
                st.stream = Some(stream_handle);
            }
            Ok(source_obj)
        }
    }
}

impl Drop for CamMediaSource {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

impl IMFMediaEventGenerator_Impl for CamMediaSource_Impl {
    fn GetEvent(&self, dwflags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> WinResult<IMFMediaEvent> {
        if self.state.lock().unwrap().shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        unsafe { self.queue.GetEvent(dwflags.0) }
    }
    fn BeginGetEvent(
        &self,
        pcallback: Ref<'_, IMFAsyncCallback>,
        punkstate: Ref<'_, IUnknown>,
    ) -> WinResult<()> {
        if self.state.lock().unwrap().shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        unsafe { self.queue.BeginGetEvent(pcallback.as_ref(), punkstate.as_ref()) }
    }
    fn EndGetEvent(&self, presult: Ref<'_, IMFAsyncResult>) -> WinResult<IMFMediaEvent> {
        if self.state.lock().unwrap().shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        unsafe { self.queue.EndGetEvent(presult.as_ref()) }
    }
    fn QueueEvent(
        &self,
        met: u32,
        guidextendedtype: *const GUID,
        hrstatus: HRESULT,
        pvvalue: *const PROPVARIANT,
    ) -> WinResult<()> {
        if self.state.lock().unwrap().shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        unsafe {
            self.queue
                .QueueEventParamVar(met, guidextendedtype, hrstatus, pvvalue)
        }
    }
}

impl IMFMediaSource_Impl for CamMediaSource_Impl {
    fn GetCharacteristics(&self) -> WinResult<u32> {
        if self.state.lock().unwrap().shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }

    fn CreatePresentationDescriptor(&self) -> WinResult<IMFPresentationDescriptor> {
        if self.state.lock().unwrap().shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        unsafe { self.pd.Clone() }
    }

    fn Start(
        &self,
        ppresentationdescriptor: Ref<'_, IMFPresentationDescriptor>,
        _pguidtimeformat: *const GUID,
        pvarstartposition: *const PROPVARIANT,
    ) -> WinResult<()> {
        let pd = ppresentationdescriptor.ok()?;
        let mut st = self.state.lock().unwrap();
        if st.shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        let mut selected = BOOL(0);
        let mut _sd = None;
        unsafe {
            pd.GetStreamDescriptorByIndex(0, &mut selected, &mut _sd)?;
        }
        let stream_opt = st.stream.clone();
        let first = !st.started_once;
        st.started_once = true;
        drop(st);

        unsafe {
            if selected.as_bool()
                && let Some(stream) = stream_opt
            {
                let ev_type = if first {
                    MENewStream.0 as u32
                } else {
                    MEUpdatedStream.0 as u32
                };
                let stream_unk: IUnknown = stream.com.cast()?;
                self.queue
                    .QueueEventParamUnk(ev_type, &GUID::zeroed(), S_OK, &stream_unk)?;
                stream.start(pvarstartposition)?;
            }
            self.queue.QueueEventParamVar(
                MESourceStarted.0 as u32,
                &GUID::zeroed(),
                S_OK,
                pvarstartposition,
            )?;
        }
        Ok(())
    }

    fn Stop(&self) -> WinResult<()> {
        let stream_opt = {
            let st = self.state.lock().unwrap();
            if st.shutdown {
                return Err(MF_E_SHUTDOWN.into());
            }
            st.stream.clone()
        };
        if let Some(stream) = stream_opt {
            stream.stop()?;
        }
        unsafe {
            self.queue.QueueEventParamVar(
                MESourceStopped.0 as u32,
                &GUID::zeroed(),
                S_OK,
                std::ptr::null(),
            )?;
        }
        Ok(())
    }

    fn Pause(&self) -> WinResult<()> {
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }

    fn Shutdown(&self) -> WinResult<()> {
        let stream_opt = {
            let mut st = self.state.lock().unwrap();
            if st.shutdown {
                return Ok(());
            }
            st.shutdown = true;
            st.stream.take()
        };
        if let Some(stream) = stream_opt {
            stream.shutdown();
        }
        unsafe {
            let _ = self.queue.Shutdown();
        }
        Ok(())
    }
}

impl IMFMediaSourceEx_Impl for CamMediaSource_Impl {
    fn GetSourceAttributes(&self) -> WinResult<IMFAttributes> {
        if self.state.lock().unwrap().shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        Ok(self.source_attrs.clone())
    }

    fn GetStreamAttributes(&self, dwstreamidentifier: u32) -> WinResult<IMFAttributes> {
        if self.state.lock().unwrap().shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        if dwstreamidentifier != 0 {
            return Err(MF_E_INVALIDSTREAMNUMBER.into());
        }
        Ok(self.stream_attrs.clone())
    }

    fn SetD3DManager(&self, _pmanager: Ref<'_, IUnknown>) -> WinResult<()> {
        Ok(())
    }
}

impl IMFGetService_Impl for CamMediaSource_Impl {
    fn GetService(
        &self,
        guidservice: *const GUID,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> WinResult<()> {
        if guidservice.is_null() || riid.is_null() || ppvobject.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *ppvobject = std::ptr::null_mut();
            let svc = *guidservice;
            if svc == MF_PROPERTY_HANDLER_SERVICE || *riid == IKsControl::IID {
                let hr = self.as_interface::<IUnknown>().query(&*riid, ppvobject);
                return if hr.is_ok() { Ok(()) } else { Err(hr.into()) };
            }
        }
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}

impl IKsControl_Impl for CamMediaSource_Impl {
    fn KsProperty(
        &self,
        _property: *const KSIDENTIFIER,
        _propertylength: u32,
        _propertydata: *mut c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> WinResult<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(E_PROP_SET_UNSUPPORTED.into())
    }

    fn KsMethod(
        &self,
        _method: *const KSIDENTIFIER,
        _methodlength: u32,
        _methoddata: *mut c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> WinResult<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(E_PROP_SET_UNSUPPORTED.into())
    }

    fn KsEvent(
        &self,
        _event: *const KSIDENTIFIER,
        _eventlength: u32,
        _eventdata: *mut c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> WinResult<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(E_PROP_SET_UNSUPPORTED.into())
    }
}

// =========================================================================
// CamMediaStream (IMFMediaStream2 + IMFMediaEventGenerator + IKsControl)
// =========================================================================

struct StreamInner {
    shutdown: bool,
    state: MF_STREAM_STATE,
    demand_counted: bool,
    parent: Option<IMFMediaSource>,
    reader: Option<shm::FrameReader>,
    demand: Option<shm::DemandWriter>,
    last_open_try: Instant,
    last_sample_at: Option<Instant>,
    frame_idx: u64,
    queue: IMFMediaEventQueue,
}

#[implement(
    IMFMediaStream2,
    IMFMediaStream,
    IMFMediaEventGenerator,
    IKsControl
)]
struct CamMediaStream {
    sd: IMFStreamDescriptor,
    inner: Arc<Mutex<StreamInner>>,
}

impl CamMediaStream {
    fn new(parent: &IMFMediaSourceEx, sd: IMFStreamDescriptor) -> WinResult<CamStreamHandle> {
        let queue = unsafe { MFCreateEventQueue()? };
        let parent_src: IMFMediaSource = parent.cast()?;
        let inner = Arc::new(Mutex::new(StreamInner {
            shutdown: false,
            state: MF_STREAM_STATE_STOPPED,
            demand_counted: false,
            parent: Some(parent_src),
            reader: shm::FrameReader::try_open(),
            demand: shm::DemandWriter::try_open(),
            last_open_try: Instant::now() - Duration::from_secs(2),
            last_sample_at: None,
            frame_idx: 0,
            queue,
        }));
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let com: IMFMediaStream2 = Self {
            sd,
            inner: Arc::clone(&inner),
        }
        .into();
        Ok(CamStreamHandle { com, shared: inner })
    }
}

impl Drop for CamMediaStream {
    fn drop(&mut self) {
        if let Ok(mut g) = self.inner.lock()
            && g.demand_counted
        {
            g.demand_counted = false;
            if let Some(ref d) = g.demand {
                d.set_stream_active(false);
            }
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

impl CamStreamHandle {
    fn start(&self, start_pos: *const PROPVARIANT) -> WinResult<()> {
        let mut g = self.shared.lock().unwrap();
        if g.shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        g.state = MF_STREAM_STATE_RUNNING;
        if g.demand.is_none() {
            g.demand = shm::DemandWriter::try_open();
        }
        if !g.demand_counted {
            g.demand_counted = true;
            if let Some(ref d) = g.demand {
                d.set_stream_active(true);
            }
        }
        unsafe {
            g.queue.QueueEventParamVar(
                MEStreamStarted.0 as u32,
                &GUID::zeroed(),
                S_OK,
                start_pos,
            )?;
        }
        Ok(())
    }

    fn stop(&self) -> WinResult<()> {
        let mut g = self.shared.lock().unwrap();
        if g.shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        g.state = MF_STREAM_STATE_STOPPED;
        if g.demand_counted {
            g.demand_counted = false;
            if let Some(ref d) = g.demand {
                d.set_stream_active(false);
            }
        }
        unsafe {
            g.queue.QueueEventParamVar(
                MEStreamStopped.0 as u32,
                &GUID::zeroed(),
                S_OK,
                std::ptr::null(),
            )?;
        }
        Ok(())
    }

    fn shutdown(&self) {
        let mut g = self.shared.lock().unwrap();
        if g.shutdown {
            return;
        }
        g.shutdown = true;
        g.state = MF_STREAM_STATE_STOPPED;
        if g.demand_counted {
            g.demand_counted = false;
            if let Some(ref d) = g.demand {
                d.set_stream_active(false);
            }
        }
        g.parent = None;
        unsafe {
            let _ = g.queue.Shutdown();
        }
    }
}

impl IMFMediaEventGenerator_Impl for CamMediaStream_Impl {
    fn GetEvent(&self, dwflags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> WinResult<IMFMediaEvent> {
        let q = {
            let g = self.inner.lock().unwrap();
            if g.shutdown {
                return Err(MF_E_SHUTDOWN.into());
            }
            g.queue.clone()
        };
        unsafe { q.GetEvent(dwflags.0) }
    }
    fn BeginGetEvent(
        &self,
        pcallback: Ref<'_, IMFAsyncCallback>,
        punkstate: Ref<'_, IUnknown>,
    ) -> WinResult<()> {
        let q = {
            let g = self.inner.lock().unwrap();
            if g.shutdown {
                return Err(MF_E_SHUTDOWN.into());
            }
            g.queue.clone()
        };
        unsafe { q.BeginGetEvent(pcallback.as_ref(), punkstate.as_ref()) }
    }
    fn EndGetEvent(&self, presult: Ref<'_, IMFAsyncResult>) -> WinResult<IMFMediaEvent> {
        let q = {
            let g = self.inner.lock().unwrap();
            if g.shutdown {
                return Err(MF_E_SHUTDOWN.into());
            }
            g.queue.clone()
        };
        unsafe { q.EndGetEvent(presult.as_ref()) }
    }
    fn QueueEvent(
        &self,
        met: u32,
        guidextendedtype: *const GUID,
        hrstatus: HRESULT,
        pvvalue: *const PROPVARIANT,
    ) -> WinResult<()> {
        let q = {
            let g = self.inner.lock().unwrap();
            if g.shutdown {
                return Err(MF_E_SHUTDOWN.into());
            }
            g.queue.clone()
        };
        unsafe {
            q.QueueEventParamVar(met, guidextendedtype, hrstatus, pvvalue)
        }
    }
}

impl IMFMediaStream_Impl for CamMediaStream_Impl {
    fn GetMediaSource(&self) -> WinResult<IMFMediaSource> {
        let g = self.inner.lock().unwrap();
        if g.shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        g.parent
            .clone()
            .ok_or_else(|| windows_core::Error::from(MF_E_SHUTDOWN))
    }

    fn GetStreamDescriptor(&self) -> WinResult<IMFStreamDescriptor> {
        if self.inner.lock().unwrap().shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        Ok(self.sd.clone())
    }

    fn RequestSample(&self, ptoken: Ref<'_, IUnknown>) -> WinResult<()> {
        // Smooth 30 fps pacing outside the mutex so Stop/Shutdown never blocks long.
        let wait_dur = {
            let g = self.inner.lock().unwrap();
            if g.shutdown {
                return Err(MF_E_SHUTDOWN.into());
            }
            g.last_sample_at.and_then(|last| {
                let target = Duration::from_micros(33_333);
                target.checked_sub(last.elapsed())
            })
        };
        if let Some(d) = wait_dur
            && d > Duration::from_millis(1)
        {
            std::thread::sleep(d.min(Duration::from_millis(33)));
        }

        let mut g = self.inner.lock().unwrap();
        if g.shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        g.last_sample_at = Some(Instant::now());
        g.frame_idx = g.frame_idx.wrapping_add(1);

        if g.demand.is_none() && g.last_open_try.elapsed() >= Duration::from_millis(500) {
            g.demand = shm::DemandWriter::try_open();
        }
        let need_count = !g.demand_counted;
        if let Some(ref d) = g.demand {
            if need_count {
                d.set_stream_active(true);
            } else {
                d.touch_sample();
            }
        }
        if need_count && g.demand.is_some() {
            g.demand_counted = true;
        }
        if g.reader.is_none() && g.last_open_try.elapsed() >= Duration::from_millis(500) {
            g.last_open_try = Instant::now();
            g.reader = shm::FrameReader::try_open();
        }

        unsafe {
            let buf = MFCreate2DMediaBuffer(
                shm::FRAME_W,
                shm::FRAME_H,
                u32::from_le_bytes(*b"NV12"),
                false,
            )
            .or_else(|_| MFCreateMemoryBuffer(shm::NV12_BYTES as u32))?;

            let mut ptr = std::ptr::null_mut();
            let mut max_len = 0u32;
            buf.Lock(&mut ptr, Some(&mut max_len), None)?;
            if !ptr.is_null() && (max_len as usize) >= shm::NV12_BYTES {
                let dst = std::slice::from_raw_parts_mut(ptr, shm::NV12_BYTES);
                let got_live = g
                    .reader
                    .as_ref()
                    .is_some_and(|r| r.read_latest_nv12(dst));
                if !got_live {
                    shm::fill_standby_nv12(dst, g.frame_idx);
                }
            }
            buf.Unlock()?;
            buf.SetCurrentLength(shm::NV12_BYTES as u32)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            let now_100ns = MFGetSystemTime();
            sample.SetSampleTime(now_100ns)?;
            sample.SetSampleDuration(333_333)?;
            if let Some(tok) = ptoken.as_ref() {
                let _ = sample.SetUnknown(&MFSampleExtension_Token, tok);
            }
            g.queue.QueueEventParamUnk(
                MEMediaSample.0 as u32,
                &GUID::zeroed(),
                S_OK,
                &sample,
            )?;
        }
        Ok(())
    }
}

impl IMFMediaStream2_Impl for CamMediaStream_Impl {
    fn SetStreamState(&self, value: MF_STREAM_STATE) -> WinResult<()> {
        let mut g = self.inner.lock().unwrap();
        if g.shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        match value {
            MF_STREAM_STATE_RUNNING => {
                g.state = value;
                if g.demand.is_none() {
                    g.demand = shm::DemandWriter::try_open();
                }
                if !g.demand_counted {
                    g.demand_counted = true;
                    if let Some(ref d) = g.demand {
                        d.set_stream_active(true);
                    }
                }
                Ok(())
            }
            MF_STREAM_STATE_STOPPED | MF_STREAM_STATE_PAUSED => {
                g.state = value;
                if g.demand_counted {
                    g.demand_counted = false;
                    if let Some(ref d) = g.demand {
                        d.set_stream_active(false);
                    }
                }
                Ok(())
            }
            _ => Err(E_INVALIDARG.into()),
        }
    }

    fn GetStreamState(&self) -> WinResult<MF_STREAM_STATE> {
        let g = self.inner.lock().unwrap();
        if g.shutdown {
            return Err(MF_E_SHUTDOWN.into());
        }
        Ok(g.state)
    }
}

impl IKsControl_Impl for CamMediaStream_Impl {
    fn KsProperty(
        &self,
        _property: *const KSIDENTIFIER,
        _propertylength: u32,
        _propertydata: *mut c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> WinResult<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(E_PROP_SET_UNSUPPORTED.into())
    }

    fn KsMethod(
        &self,
        _method: *const KSIDENTIFIER,
        _methodlength: u32,
        _methoddata: *mut c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> WinResult<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(E_PROP_SET_UNSUPPORTED.into())
    }

    fn KsEvent(
        &self,
        _event: *const KSIDENTIFIER,
        _eventlength: u32,
        _eventdata: *mut c_void,
        _datalength: u32,
        bytesreturned: *mut u32,
    ) -> WinResult<()> {
        if !bytesreturned.is_null() {
            unsafe { *bytesreturned = 0 };
        }
        Err(E_PROP_SET_UNSUPPORTED.into())
    }
}
