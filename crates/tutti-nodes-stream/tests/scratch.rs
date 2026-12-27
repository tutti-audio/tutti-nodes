//! What a feeder allocates, and when: its own binary, under an allocator that counts the bytes
//! of this thread.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::num::NonZeroUsize;

use tutti_buffers::AudioBuf;
use tutti_nodes_stream::{Feeder, FillProgress, LoadRequest, MemorySource};
use tutti_units::{SampleRate, Samples};

thread_local! {
    static BYTES: Cell<usize> = const { Cell::new(0) };
}

/// The system's allocator, adding up what each thread asks of it.
struct Counting;

// SAFETY: every call is the system allocator's, with the arguments it was given.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        BYTES.set(BYTES.get() + layout.size());
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` was allocated by `alloc` above, so by `System`, with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The bytes this thread allocates in `work`.
fn allocated<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = BYTES.get();
    let out = work();
    (out, BYTES.get() - before)
}

const PAGE: usize = 8_192;
/// The bytes of one mono `f32` page.
const PAGE_BYTES: usize = PAGE * size_of::<f32>();

/// The page a source is read into is made at the first load, not with the feeder: one with
/// nothing to load keeps no audio. It is made once, so a later load makes its page buffer only.
#[test]
fn the_read_page_is_made_at_the_first_load() {
    let rate = SampleRate::from_hz(48_000).expect("a rate");
    let audio = AudioBuf::from_mono(rate, &vec![0.0f32; 4 * PAGE]);
    let page = NonZeroUsize::new(PAGE).expect("a page");
    let ahead = NonZeroUsize::new(4).expect("slots");
    let (made, at_new) =
        allocated(|| Feeder::new(MemorySource::new(audio), page, ahead, 0).expect("a feeder"));
    let (mut feeder, _pages) = made;
    assert!(at_new < PAGE_BYTES, "{at_new} bytes with the feeder");

    let spans = [Samples::ZERO..Samples::new(2 * PAGE)];
    let mut load = || {
        allocated(|| {
            feeder
                .fill(&mut LoadRequest::new(&spans), &mut [])
                .expect("a load")
        })
    };
    let (filled, first) = load();
    assert_eq!(filled, FillProgress::PageSent);
    assert!(first >= 2 * PAGE_BYTES, "{first} bytes at the first load");
    let (filled, second) = load();
    assert_eq!(filled, FillProgress::PageSent);
    assert!(
        (PAGE_BYTES..2 * PAGE_BYTES).contains(&second),
        "{second} bytes at the second load"
    );
}
