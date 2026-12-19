//! 暂存项拖出：OLE DoDragDrop（文件 CF_HDROP / 文本 CF_UNICODETEXT）。

use std::mem::ManuallyDrop;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::core::{implement, BOOL, HRESULT};
use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
    E_INVALIDARG, E_NOTIMPL, HGLOBAL, OLE_E_ADVISENOTSUPPORTED, POINT, S_OK,
};
use windows::Win32::System::Com::{
    IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, DVASPECT_CONTENT,
    FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, CF_HDROP, CF_UNICODETEXT, DROPEFFECT,
    DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
};
use windows::Win32::System::SystemServices::{MODIFIERKEYS_FLAGS, MK_LBUTTON, MK_RBUTTON};
use windows::Win32::UI::Shell::DROPFILES;

#[implement(IDataObject, IDropSource)]
struct StashDragData {
    files: Vec<PathBuf>,
    text: Option<String>,
}

fn alloc_global(bytes: &[u8]) -> Result<HGLOBAL, windows::core::Error> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            return Err(windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        Ok(h)
    }
}

fn wide_bytes(s: &str) -> Vec<u8> {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    w.push(0);
    let bytes = w.len() * 2;
    let ptr = w.as_ptr() as *const u8;
    unsafe { std::slice::from_raw_parts(ptr, bytes).to_vec() }
}

impl StashDragData {
    fn supports(&self, fmt: &FORMATETC) -> bool {
        if fmt.dwAspect != DVASPECT_CONTENT.0 || fmt.lindex != -1 {
            return false;
        }
        if fmt.tymed & (TYMED_HGLOBAL.0 as u32) == 0 || fmt.ptd.is_null() == false {
            return false;
        }
        if fmt.cfFormat == CF_HDROP.0 && !self.files.is_empty() {
            return true;
        }
        if fmt.cfFormat == CF_UNICODETEXT.0 && self.text.is_some() {
            return true;
        }
        false
    }
}

impl IDataObject_Impl for StashDragData_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        if pformatetcin.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let fmt = unsafe { *pformatetcin };
        if !self.supports(&fmt) {
            return Err(DV_E_FORMATETC.into());
        }
        unsafe {
            if fmt.cfFormat == CF_HDROP.0 {
                // DROPFILES 头 + 宽字符路径列表（双 \0 结尾）
                let mut payload: Vec<u16> = Vec::new();
                for p in &self.files {
                    payload.extend(p.as_os_str().encode_wide());
                    payload.push(0);
                }
                payload.push(0);
                let header = std::mem::size_of::<DROPFILES>();
                let total = header + payload.len() * 2;
                let mut buf = vec![0u8; total];
                let df = DROPFILES {
                    pFiles: header as u32,
                    pt: POINT { x: 0, y: 0 },
                    fNC: BOOL(0),
                    fWide: BOOL(1),
                };
                std::ptr::copy_nonoverlapping(
                    &df as *const DROPFILES as *const u8,
                    buf.as_mut_ptr(),
                    header,
                );
                std::ptr::copy_nonoverlapping(
                    payload.as_ptr() as *const u8,
                    buf.as_mut_ptr().add(header),
                    payload.len() * 2,
                );
                let h = alloc_global(&buf)?;
                Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 { hGlobal: h },
                    pUnkForRelease: ManuallyDrop::new(None),
                })
            } else {
                let bytes = wide_bytes(self.text.as_deref().unwrap_or(""));
                let h = alloc_global(&bytes)?;
                Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 { hGlobal: h },
                    pUnkForRelease: ManuallyDrop::new(None),
                })
            }
        }
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        if pformatetc.is_null() {
            return E_INVALIDARG;
        }
        let fmt = unsafe { *pformatetc };
        if self.supports(&fmt) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        _pformatectin: *const FORMATETC,
        _pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        E_NOTIMPL
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, _dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
        Err(E_NOTIMPL.into())
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: windows::core::Ref<IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

impl IDropSource_Impl for StashDragData_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> HRESULT {
        if fescapepressed.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        let buttons = (MK_LBUTTON.0 | MK_RBUTTON.0) as u32;
        if grfkeystate.0 & buttons == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// 在当前线程发起 OLE 拖拽（会阻塞直到放下或取消）。
/// 返回 true 表示目标接受了这次拖放（已成功拖出）。
pub fn start_stash_drag(item: &crate::model::StashItem) -> bool {
    let (files, text) = if item.kind == "file" {
        (vec![PathBuf::from(&item.path)], None)
    } else {
        (Vec::new(), Some(item.text.clone()))
    };
    if files.is_empty() && text.is_none() {
        return false;
    }
    unsafe {
        let obj: windows::core::ComObject<StashDragData> = StashDragData { files, text }.into();
        let data: IDataObject = obj.to_interface();
        let source: IDropSource = obj.to_interface();
        let mut effect = DROPEFFECT::default();
        let allowed = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        let hr = DoDragDrop(&data, &source, allowed, &mut effect);
        if hr == DRAGDROP_S_DROP {
            eprintln!("[drag] 已拖出，effect=0x{:X}", effect.0);
            effect.0 != 0
        } else if hr == DRAGDROP_S_CANCEL {
            eprintln!("[drag] 已取消");
            false
        } else {
            eprintln!("[drag] DoDragDrop 返回 0x{:08X}", hr.0);
            false
        }
    }
}