//! 监听文件夹变化（FSEvents）：有文件新增、删除、改名、改内容时发一个信号，界面重新扫描。
//!
//! 只关心这个文件夹本身的文件（和扫描一样不进子文件夹）；系统会把 0.3 秒内的变化合并成一批。
use std::ffi::{CStr, OsStr, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::TCFType;
use core_foundation::string::CFString;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

type StreamRef = *mut c_void;
type Queue = *mut c_void;

#[repr(C)]
struct StreamContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

type Callback = extern "C" fn(StreamRef, *mut c_void, usize, *const *const c_char, *const u32, *const u64);

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        alloc: *const c_void,
        cb: Callback,
        ctx: *const StreamContext,
        paths: CFArrayRef,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> StreamRef;
    fn FSEventStreamSetDispatchQueue(s: StreamRef, q: Queue);
    fn FSEventStreamStart(s: StreamRef) -> bool;
    fn FSEventStreamStop(s: StreamRef);
    fn FSEventStreamInvalidate(s: StreamRef);
    fn FSEventStreamRelease(s: StreamRef);
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> Queue;
    fn dispatch_release(q: Queue);
    fn dispatch_sync_f(q: Queue, ctx: *mut c_void, f: extern "C" fn(*mut c_void));
}

const SINCE_NOW: u64 = u64::MAX;
const FLAG_NO_DEFER: u32 = 0x02;
const FLAG_WATCH_ROOT: u32 = 0x04;
const FLAG_FILE_EVENTS: u32 = 0x10;
/// 合并多少秒内的变化
const LATENCY: f64 = 0.3;

struct Shared {
    dir: PathBuf,
    tx: UnboundedSender<()>,
}

/// 只要还拿着它就一直在监听；丢掉就停止
pub struct Watcher {
    stream: StreamRef,
    queue: Queue,
    shared: *mut Shared,
}

/// 这个变化是否和文件夹本身的文件有关
fn relevant(dir: &Path, changed: &Path) -> bool {
    changed == dir || changed.parent() == Some(dir)
}

extern "C" fn on_events(_: StreamRef, info: *mut c_void, n: usize, paths: *const *const c_char, _: *const u32, _: *const u64) {
    let shared = unsafe { &*(info as *const Shared) };
    let hit = (0..n).any(|i| {
        let p = unsafe { CStr::from_ptr(*paths.add(i)) };
        relevant(&shared.dir, Path::new(OsStr::from_bytes(p.to_bytes())))
    });
    if hit {
        let _ = shared.tx.unbounded_send(());
    }
}

extern "C" fn noop(_: *mut c_void) {}

impl Watcher {
    /// 开始监听 `dir`；返回监听器和变化信号
    pub fn new(dir: &Path) -> Option<(Watcher, UnboundedReceiver<()>)> {
        // FSEvents 报告的是解析过符号链接的真实路径（例如 /tmp → /private/tmp）
        let real = std::fs::canonicalize(dir).ok()?;
        let (tx, rx) = unbounded();
        let shared = Box::into_raw(Box::new(Shared { dir: real.clone(), tx }));
        let ctx = StreamContext {
            version: 0,
            info: shared as *mut c_void,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
        };
        let paths = CFArray::from_CFTypes(&[CFString::new(&real.to_string_lossy())]);
        unsafe {
            let stream = FSEventStreamCreate(
                std::ptr::null(),
                on_events,
                &ctx,
                paths.as_concrete_TypeRef(),
                SINCE_NOW,
                LATENCY,
                FLAG_FILE_EVENTS | FLAG_NO_DEFER | FLAG_WATCH_ROOT,
            );
            if stream.is_null() {
                drop(Box::from_raw(shared));
                return None;
            }
            let queue = dispatch_queue_create(c"lumen.watch".as_ptr(), std::ptr::null());
            FSEventStreamSetDispatchQueue(stream, queue);
            if !FSEventStreamStart(stream) {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                dispatch_release(queue);
                drop(Box::from_raw(shared));
                return None;
            }
            Some((Watcher { stream, queue, shared }, rx))
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
            // 等队列里可能还在跑的回调结束，再释放回调用到的数据
            dispatch_sync_f(self.queue, std::ptr::null_mut(), noop);
            dispatch_release(self.queue);
            drop(Box::from_raw(self.shared));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use std::time::{Duration, Instant};

    /// 在超时之前收到至少一个信号
    fn got_signal(rx: &mut UnboundedReceiver<()>, timeout: Duration) -> bool {
        let t = Instant::now();
        while t.elapsed() < timeout {
            if rx.try_recv().is_ok() {
                // 把同一批的其余信号也取掉
                while rx.try_recv().is_ok() {}
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn relevance() {
        let d = Path::new("/a/b");
        assert!(relevant(d, Path::new("/a/b/x.jpg")));
        assert!(relevant(d, Path::new("/a/b")));
        assert!(!relevant(d, Path::new("/a/b/sub/x.jpg")));
        assert!(!relevant(d, Path::new("/a/bc/x.jpg")));
    }

    #[test]
    fn sees_changes() {
        let dir = std::env::temp_dir().join(format!("lumen-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let (w, mut rx) = Watcher::new(&dir).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(dir.join("a.jpg"), b"1").unwrap();
        assert!(got_signal(&mut rx, Duration::from_secs(3)), "新增文件");
        std::fs::rename(dir.join("a.jpg"), dir.join("b.jpg")).unwrap();
        assert!(got_signal(&mut rx, Duration::from_secs(3)), "改名");
        // 子文件夹里的变化不算
        std::fs::write(dir.join("sub/c.jpg"), b"1").unwrap();
        assert!(!got_signal(&mut rx, Duration::from_millis(1200)), "子文件夹");
        std::fs::remove_file(dir.join("b.jpg")).unwrap();
        assert!(got_signal(&mut rx, Duration::from_secs(3)), "删除");
        drop(w);
        // 停止之后通道关闭
        assert_eq!(futures::executor::block_on(rx.next()), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
