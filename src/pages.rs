//! macOS retains large freed replay buffers long after a checkpoint.
//! Give those allocations their own anonymous mapping in the two executables.
use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr;

#[global_allocator]
static MEMORY: Pages = Pages;

struct Pages;

const LARGE: usize = 512 << 10;

fn mapped(layout: Layout) -> bool {
    layout.size() >= LARGE && layout.align() <= 4096
}

// SAFETY: mmap returns fresh, zeroed storage aligned to at least 4096 bytes on
// macOS. The layout alone determines the matching release, including on resize.
// A failed mapping must not fall back to System, which would need a different free.
unsafe impl GlobalAlloc for Pages {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !mapped(layout) {
            return unsafe { System.alloc(layout) };
        }
        let access = libc::PROT_READ | libc::PROT_WRITE;
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
        let p = unsafe { libc::mmap(ptr::null_mut(), layout.size(), access, flags, -1, 0) };
        if p == libc::MAP_FAILED { ptr::null_mut() } else { p.cast() }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if mapped(layout) { unsafe { self.alloc(layout) } } else { unsafe { System.alloc_zeroed(layout) } }
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        if mapped(layout) {
            unsafe { libc::munmap(p.cast(), layout.size()) };
        } else {
            unsafe { System.dealloc(p, layout) };
        }
    }

    unsafe fn realloc(&self, p: *mut u8, old: Layout, size: usize) -> *mut u8 {
        // SAFETY: GlobalAlloc requires a valid new size with the old alignment.
        let new = unsafe { Layout::from_size_align_unchecked(size, old.align()) };
        if !mapped(old) && !mapped(new) {
            return unsafe { System.realloc(p, old, size) };
        }
        let next = unsafe { self.alloc(new) };
        if !next.is_null() {
            // Both allocations are live and disjoint. On failure the old one stays live.
            unsafe {
                ptr::copy_nonoverlapping(p, next, size.min(old.size()));
                self.dealloc(p, old);
            }
        }
        next
    }
}

#[test]
fn resizing_across_the_mapping_boundary_preserves_the_prefix() {
    let mut bytes = vec![((LARGE - 1) % 251) as u8; LARGE - 1];
    for n in [LARGE, LARGE + 17, 2 * LARGE + 1, LARGE, LARGE - 1, 37] {
        let old = bytes.len();
        bytes.resize(n, 0);
        bytes.shrink_to_fit();
        assert!(bytes[..old.min(n)].iter().all(|&b| b == (old % 251) as u8));
        assert!(bytes[old.min(n)..].iter().all(|&b| b == 0));
        bytes.fill((n % 251) as u8);
    }
}

#[test]
fn zeroed_and_overaligned_allocations_keep_their_layout() {
    #[repr(align(8192))]
    struct Aligned([u8; 8192]);
    let bytes = vec![0u8; LARGE + 1];
    assert!(bytes.iter().all(|&b| b == 0));
    let blocks = Vec::from_iter((0..65).map(|_| Aligned([7; 8192])));
    assert!(!mapped(Layout::array::<Aligned>(blocks.len()).unwrap()));
    assert!(blocks.as_ptr().is_aligned());
    assert_eq!(blocks.last().unwrap().0[8191], 7);
}
