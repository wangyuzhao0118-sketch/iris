//! 过渡动画的时长和缓动曲线（思路来自 prj22 的 anim.rs）。
//!
//! 视图记下动画开始的时刻，渲染时用 `progress` 算出进度；没走完就请求下一帧。
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 调试用：环境变量 `LUMEN_SLOW_ANIM=10` 让所有动画慢 10 倍，方便截图检查中间帧
fn ms(n: u64) -> Duration {
    static SLOW: OnceLock<u64> = OnceLock::new();
    let k = *SLOW.get_or_init(|| std::env::var("LUMEN_SLOW_ANIM").ok().and_then(|v| v.parse().ok()).unwrap_or(1).max(1));
    Duration::from_millis(n * k)
}

/// 缩略图淡入
pub fn thumb() -> Duration {
    ms(180)
}
/// 进入单张 / 回到网格
pub fn enter() -> Duration {
    ms(220)
}
/// 切换上一张 / 下一张
pub fn switch() -> Duration {
    ms(170)
}

/// 先快后慢
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// 从 `start` 起经过 `dur` 的进度，0 ~ 1
pub fn progress(start: Instant, dur: Duration) -> f32 {
    if dur.is_zero() {
        return 1.0;
    }
    (start.elapsed().as_secs_f32() / dur.as_secs_f32()).min(1.0)
}

/// 一个「已经结束」的起点，用来初始化
pub fn done() -> Instant {
    Instant::now() - Duration::from_secs(3600)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(ease_out(0.3) > 0.3);
        assert_eq!(progress(done(), thumb()), 1.0);
        assert!(progress(Instant::now(), Duration::from_secs(10)) < 0.1);
        assert_eq!(progress(Instant::now(), Duration::ZERO), 1.0);
    }
}
