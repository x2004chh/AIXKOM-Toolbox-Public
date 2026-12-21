//! Host-owned capability. Bridge arguments can never enable platform writes.
#[derive(Clone, Copy, Default)]
pub struct WritePolicy {
    allowed: bool,
}
impl WritePolicy {
    pub fn require(self) -> Result<(), &'static str> {
        if self.allowed {
            Ok(())
        } else {
            Err("当前版本未开启千川写入操作。")
        }
    }
    // test-doubles is forbidden in release builds by dedicated-session.
    #[cfg(any(test, feature = "test-doubles"))]
    pub fn offline_allowed() -> Self {
        Self { allowed: true }
    }
}
