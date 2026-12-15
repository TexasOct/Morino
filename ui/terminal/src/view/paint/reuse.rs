//! Draw-local, direct-mapped reuse for content-independent native resources.
//! A fixed array bounds both storage and lookup work, including truecolor noise.
const SLOTS: usize = 64;

pub struct Reuse<T> {
    slots: [Option<([u8; 3], T)>; SLOTS],
}

impl<T> Default for Reuse<T> {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| None),
        }
    }
}

impl<T> Reuse<T> {
    pub fn get_or_insert_with(&mut self, rgb: [u8; 3], create: impl FnOnce() -> T) -> &T {
        let [r, g, b] = rgb.map(usize::from);
        let index = (r.wrapping_mul(3) ^ g.wrapping_mul(5) ^ b.wrapping_mul(7)) % SLOTS;
        let slot = &mut self.slots[index];
        if slot.as_ref().is_none_or(|(key, _)| *key != rgb) {
            *slot = Some((rgb, create()));
        }
        &slot.as_ref().expect("populated resource slot").1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_color_builds_once_and_collisions_replace_without_aliasing() {
        let mut reuse = Reuse::default();
        let mut builds = 0;
        for _ in 0..1920 {
            assert_eq!(
                *reuse.get_or_insert_with([1, 2, 3], || {
                    builds += 1;
                    builds
                }),
                1
            );
        }
        assert_eq!(builds, 1);
        // Equal slot, different RGB: never return a resource for the old color.
        assert_eq!(*reuse.get_or_insert_with([65, 2, 3], || 2), 2);
        assert_eq!(*reuse.get_or_insert_with([1, 2, 3], || 3), 3);
    }
    #[test]
    fn truecolor_stream_is_bounded_and_draw_scope_releases_every_resource() {
        let alive = std::rc::Rc::new(std::cell::Cell::new(0));
        struct Resource(std::rc::Rc<std::cell::Cell<usize>>);
        impl Drop for Resource {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }
        {
            let mut reuse = Reuse::default();
            for i in 0..32768_u32 {
                let key = [i as u8, (i >> 8) as u8, (i >> 16) as u8];
                reuse.get_or_insert_with(key, || {
                    alive.set(alive.get() + 1);
                    Resource(alive.clone())
                });
                assert!(alive.get() <= SLOTS);
            }
            assert_eq!(alive.get(), SLOTS);
        }
        assert_eq!(alive.get(), 0);
    }
}
