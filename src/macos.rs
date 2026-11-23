#![allow(unexpected_cfgs)] // objc 0.2 的宏会触发这个警告
//! 和 Finder 打交道：移到废纸篓、在 Finder 中显示。
use std::ffi::{CStr, CString, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use objc::runtime::{BOOL, NO, Object};
use objc::{class, msg_send, sel, sel_impl};

type Id = *mut Object;

/// 路径 → NSURL（autorelease）；按文件系统字节构造，不怕奇怪的文件名
unsafe fn file_url(path: &Path) -> Id {
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return std::ptr::null_mut() };
    unsafe {
        msg_send![class!(NSURL), fileURLWithFileSystemRepresentation: c.as_ptr() isDirectory: NO relativeToURL: std::ptr::null_mut::<Object>()]
    }
}

unsafe fn url_path(url: Id) -> Option<PathBuf> {
    if url.is_null() {
        return None;
    }
    let p: *const c_char = unsafe { msg_send![url, fileSystemRepresentation] };
    if p.is_null() {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(p) }.to_bytes())))
}

unsafe fn error_text(err: Id) -> String {
    if err.is_null() {
        return "未知错误".into();
    }
    unsafe {
        let s: Id = msg_send![err, localizedDescription];
        let p: *const c_char = msg_send![s, UTF8String];
        if p.is_null() { "未知错误".into() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }
}

/// 移到废纸篓（和 Finder 里 ⌘⌫ 一样，能在废纸篓里找回）；返回它在废纸篓里的新路径，撤销时用
pub fn trash(path: &Path) -> Result<PathBuf, String> {
    unsafe {
        let pool: Id = msg_send![class!(NSAutoreleasePool), new];
        let url = file_url(path);
        let result = if url.is_null() {
            Err("路径无效".to_string())
        } else {
            let fm: Id = msg_send![class!(NSFileManager), defaultManager];
            let mut out: Id = std::ptr::null_mut();
            let mut err: Id = std::ptr::null_mut();
            let ok: BOOL = msg_send![fm, trashItemAtURL: url resultingItemURL: &mut out error: &mut err];
            if ok != NO { url_path(out).ok_or_else(|| "找不到废纸篓里的文件".to_string()) } else { Err(error_text(err)) }
        };
        let _: () = msg_send![pool, drain];
        result
    }
}

/// 从废纸篓放回原处（撤销）
pub fn put_back(from: &Path, to: &Path) -> Result<(), String> {
    if to.exists() {
        return Err("原位置已经有同名文件".into());
    }
    std::fs::rename(from, to).map_err(|e| e.to_string())
}

/// 打开 Finder 窗口并选中这个文件
pub fn reveal(path: &Path) {
    unsafe {
        let pool: Id = msg_send![class!(NSAutoreleasePool), new];
        let url = file_url(path);
        if !url.is_null() {
            let urls: Id = msg_send![class!(NSArray), arrayWithObject: url];
            let ws: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let _: () = msg_send![ws, activateFileViewerSelectingURLs: urls];
        }
        let _: () = msg_send![pool, drain];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_and_put_back() {
        let dir = std::env::temp_dir().join(format!("lumen-trash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("测试 文件.txt");
        std::fs::write(&f, b"hello").unwrap();
        let t = trash(&f).unwrap();
        assert!(!f.exists() && t.exists(), "{t:?}");
        put_back(&t, &f).unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"hello");
        assert!(trash(&dir.join("不存在.jpg")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
