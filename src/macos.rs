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

/// 路径列表 → NSArray<NSURL>（autorelease）
unsafe fn url_array(paths: &[PathBuf]) -> Id {
    unsafe {
        let arr: Id = msg_send![class!(NSMutableArray), array];
        for p in paths {
            let url = file_url(p);
            if !url.is_null() {
                let _: () = msg_send![arr, addObject: url];
            }
        }
        arr
    }
}

/// 打开 Finder 窗口并选中这些文件
pub fn reveal(paths: &[PathBuf]) {
    unsafe {
        let pool: Id = msg_send![class!(NSAutoreleasePool), new];
        let urls = url_array(paths);
        let n: usize = msg_send![urls, count];
        if n > 0 {
            let ws: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let _: () = msg_send![ws, activateFileViewerSelectingURLs: urls];
        }
        let _: () = msg_send![pool, drain];
    }
}

/// 把文件放到剪贴板（和 Finder 里 ⌘C 一样）：可以粘贴到 Finder 复制文件，或者贴进聊天软件发送
pub fn copy_files(paths: &[PathBuf]) -> bool {
    unsafe {
        let pool: Id = msg_send![class!(NSAutoreleasePool), new];
        let pb: Id = msg_send![class!(NSPasteboard), generalPasteboard];
        let ok = write_files(pb, paths);
        let _: () = msg_send![pool, drain];
        ok
    }
}

unsafe fn write_files(pb: Id, paths: &[PathBuf]) -> bool {
    unsafe {
        let urls = url_array(paths);
        let n: usize = msg_send![urls, count];
        if n == 0 {
            return false;
        }
        let _: isize = msg_send![pb, clearContents];
        let ok: BOOL = msg_send![pb, writeObjects: urls];
        ok != NO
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

    /// 用一个临时的剪贴板测试，不动系统剪贴板
    #[test]
    fn clipboard() {
        let a = std::env::temp_dir().join("lumen 剪贴板 a.txt");
        std::fs::write(&a, b"a").unwrap();
        let a = std::fs::canonicalize(&a).unwrap();
        unsafe {
            let pool: Id = msg_send![class!(NSAutoreleasePool), new];
            let pb: Id = msg_send![class!(NSPasteboard), pasteboardWithUniqueName];
            assert!(write_files(pb, &[a.clone()]));
            let classes: Id = msg_send![class!(NSArray), arrayWithObject: class!(NSURL)];
            let items: Id = msg_send![pb, readObjectsForClasses: classes options: std::ptr::null_mut::<Object>()];
            let n: usize = msg_send![items, count];
            assert_eq!(n, 1);
            let u: Id = msg_send![items, objectAtIndex: 0usize];
            assert_eq!(url_path(u), Some(a.clone()));
            assert!(!write_files(pb, &[]));
            let _: () = msg_send![pb, releaseGlobally];
            let _: () = msg_send![pool, drain];
        }
        std::fs::remove_file(&a).unwrap();
    }
}
