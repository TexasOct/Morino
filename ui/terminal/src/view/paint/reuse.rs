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
mod tests;
