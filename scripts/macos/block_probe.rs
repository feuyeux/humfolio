//! Run via scripts/audit_release.sh on macOS, without external test libraries.
use block::ConcreteBlock;
use std::rc::Rc;
fn main() {
    let capture = Rc::new(17_i32);
    let value = Rc::clone(&capture);
    let f = ConcreteBlock::new(move |x: i32, y: f64| f64::from(*value + x) + y);
    let copied = f.clone().copy();
    let original = f.copy();
    let retained = copied.clone();
    drop(copied);
    // SAFETY: Both live blocks were created locally with this exact signature,
    // immutable captures and synchronous invocation on the creating thread.
    unsafe {
        assert_eq!(original.call((2, 0.5)), 19.5);
        assert_eq!(retained.call((3, 0.25)), 20.25);
    }
    drop(original);
    drop(retained);
    assert_eq!(Rc::strong_count(&capture), 1);
}
