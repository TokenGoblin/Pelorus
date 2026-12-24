/// Represents the limits of different runtime operations.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeLimits {
    /// Max stack size before an error is thrown.
    stack_size: usize,

    /// Max loop iterations before an error is thrown.
    loop_iteration: u64,

    /// Max backtrace count in exception.
    backtrace_limit: usize,

    /// Max function recursion limit
    recursion: usize,

    /// Where the machine's stack was when its limit was set, and how much of it may be used
    /// from there.
    native_stack: Option<(usize, usize)>,

    /// Whether recursion that goes too deep is a `RangeError` like any other.
    recursion_throws: bool,
}

/// About where the machine's stack is.
#[inline(never)]
fn stack_now() -> usize {
    let here = 0_u8;
    std::ptr::from_ref(std::hint::black_box(&here)).addr()
}

impl Default for RuntimeLimits {
    #[inline]
    fn default() -> Self {
        Self {
            loop_iteration: u64::MAX,
            recursion: 512,
            native_stack: None,
            recursion_throws: false,
            backtrace_limit: 50,
            stack_size: 1024 * 10,
        }
    }
}

impl RuntimeLimits {
    /// Return the loop iteration limit.
    ///
    /// If the limit is exceeded in a loop it will throw an error.
    ///
    /// The limit value [`u64::MAX`] means that there is no limit.
    #[inline]
    #[must_use]
    pub const fn loop_iteration_limit(&self) -> u64 {
        self.loop_iteration
    }

    /// Set the loop iteration limit.
    ///
    /// If the limit is exceeded in a loop it will throw an error.
    ///
    /// Setting the limit to [`u64::MAX`] means that there is no limit.
    #[inline]
    pub fn set_loop_iteration_limit(&mut self, value: u64) {
        self.loop_iteration = value;
    }

    /// Disable loop iteration limit.
    #[inline]
    pub fn disable_loop_iteration_limit(&mut self) {
        self.loop_iteration = u64::MAX;
    }

    /// Get max backtrace limit for an exception.
    ///
    /// Default is 50.
    #[inline]
    #[must_use]
    pub const fn backtrace_limit(&self) -> usize {
        self.backtrace_limit
    }

    /// Set max backtrace limit for an exception.
    #[inline]
    pub fn set_backtrace_limit(&mut self, value: usize) {
        self.backtrace_limit = value;
    }

    /// Get max stack size.
    #[inline]
    #[must_use]
    pub const fn stack_size_limit(&self) -> usize {
        self.stack_size
    }

    /// Set max stack size before an error is thrown.
    #[inline]
    pub fn set_stack_size_limit(&mut self, value: usize) {
        self.stack_size = value;
    }

    /// Get recursion limit.
    #[inline]
    #[must_use]
    pub const fn recursion_limit(&self) -> usize {
        self.recursion
    }

    /// Set recursion limit before an error is thrown.
    #[inline]
    pub fn set_recursion_limit(&mut self, value: usize) {
        self.recursion = value;
    }

    /// Set how much of this thread's stack scripts may use from here on, in bytes. They may
    /// run on this thread only then.
    pub fn set_native_stack_limit(&mut self, bytes: usize) {
        self.native_stack = Some((stack_now(), bytes));
    }

    /// Whether more of the machine's stack is used than may be.
    #[inline]
    pub(crate) fn is_out_of_stack(&self) -> bool {
        // Every machine this is for has a stack that grows down.
        self.native_stack
            .is_some_and(|(from, bytes)| from.saturating_sub(stack_now()) > bytes)
    }

    /// Whether recursion that goes too deep throws a `RangeError`, which a script can catch.
    #[inline]
    #[must_use]
    pub const fn recursion_throws(&self) -> bool {
        self.recursion_throws
    }

    /// Set whether recursion that goes too deep throws a `RangeError`.
    #[inline]
    pub fn set_recursion_throws(&mut self, value: bool) {
        self.recursion_throws = value;
    }
}
