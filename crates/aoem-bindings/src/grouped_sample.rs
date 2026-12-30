//! Optional, fail-closed capability. Never emulate this operator in a host.
use super::AoemDyn;
use anyhow::{ensure, Result};
use std::ffi::c_void;
use std::ptr::NonNull;

type Prepare =
    unsafe extern "C" fn(*const u8, *const u8, usize, *mut u8, *mut usize) -> *mut c_void;
type Draw = unsafe extern "C" fn(*const c_void, *const u8, *mut u64, usize) -> i32;
type Free = unsafe extern "C" fn(*mut c_void);

pub struct GroupedSample<'lib> {
    _owner: &'lib AoemDyn,
    index: NonNull<c_void>,
    commitment: [u8; 32],
    groups: usize,
    rows: usize,
    draw: Draw,
    free: Free,
}

impl AoemDyn {
    pub fn grouped_sample(
        &self,
        context: &[u8; 32],
        rows: &[[u8; 128]],
    ) -> Result<GroupedSample<'_>> {
        ensure!(!rows.is_empty(), "empty sampling index");
        let mut commitment = [0; 32];
        let mut groups = 0;
        // Resolve the entire ABI on the same pinned library before allocation.
        let (prepare, draw, free) = unsafe {
            (
                *self
                    ._lib
                    .get::<Prepare>(b"aoem_grouped_sample_prepare_v1")?,
                *self._lib.get::<Draw>(b"aoem_grouped_sample_draw_v1")?,
                *self._lib.get::<Free>(b"aoem_grouped_sample_free_v1")?,
            )
        };
        let index = NonNull::new(unsafe {
            prepare(
                context.as_ptr(),
                rows.as_ptr().cast(),
                std::mem::size_of_val(rows),
                commitment.as_mut_ptr(),
                &mut groups,
            )
        })
        .ok_or_else(|| anyhow::anyhow!("AOEM rejected sampling index"))?;
        let ready = GroupedSample {
            _owner: self,
            index,
            commitment,
            groups,
            rows: rows.len(),
            draw,
            free,
        };
        ensure!(
            (1..=rows.len()).contains(&groups) && commitment != [0; 32],
            "invalid AOEM index"
        );
        Ok(ready)
    }
}

impl GroupedSample<'_> {
    pub fn commitment(&self) -> [u8; 32] {
        self.commitment
    }
    pub fn groups(&self) -> usize {
        self.groups
    }
    pub fn sample(&self, entropy: &[u8; 32], count: usize) -> Result<Vec<u64>> {
        ensure!((1..=self.groups).contains(&count), "invalid sample size");
        let mut out = Vec::new();
        out.try_reserve_exact(count)?;
        out.resize(count, u64::MAX);
        let rc = unsafe {
            (self.draw)(
                self.index.as_ptr(),
                entropy.as_ptr(),
                out.as_mut_ptr(),
                count,
            )
        };
        ensure!(
            rc == 0 && out.iter().all(|&i| i < self.rows as u64),
            "AOEM draw failed"
        );
        Ok(out)
    }
}

impl Drop for GroupedSample<'_> {
    fn drop(&mut self) {
        unsafe { (self.free)(self.index.as_ptr()) };
    }
}
