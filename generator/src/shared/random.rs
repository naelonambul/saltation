use sha2::{Digest, Sha512};
use std::collections::HashSet;

const STATE_LEN: usize = 624;

pub struct PythonRandom {
    state: [u32; STATE_LEN],
    index: usize,
}

impl PythonRandom {
    pub fn seeded(seed: u64) -> Self {
        Self::seeded_int(i128::from(seed))
    }

    pub fn seeded_int(seed: i128) -> Self {
        Self::seeded_bytes(&seed.unsigned_abs().to_be_bytes())
    }

    pub fn seeded_str(seed: &str) -> Self {
        let mut bytes = seed.as_bytes().to_vec();
        bytes.extend_from_slice(&Sha512::digest(seed.as_bytes()));
        Self::seeded_bytes(&bytes)
    }

    pub fn seeded_bytes(integer_be: &[u8]) -> Self {
        let mut key: Vec<_> = integer_be
            .rchunks(4)
            .map(|chunk| {
                chunk
                    .iter()
                    .fold(0_u32, |word, byte| (word << 8) | u32::from(*byte))
            })
            .collect();
        while key.len() > 1 && key.last() == Some(&0) {
            key.pop();
        }
        if key.is_empty() {
            key.push(0);
        }
        let mut state = [0_u32; STATE_LEN];
        state[0] = 19_650_218;
        for i in 1..STATE_LEN {
            let previous = state[i - 1];
            state[i] = (previous ^ (previous >> 30))
                .wrapping_mul(1_812_433_253)
                .wrapping_add(i as u32);
        }

        let mut i = 1;
        for round in 0..STATE_LEN.max(key.len()) {
            let j = round % key.len();
            let previous = state[i - 1];
            state[i] = (state[i] ^ (previous ^ (previous >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i = Self::next_seed_index(&mut state, i);
        }
        for _ in 0..STATE_LEN - 1 {
            let previous = state[i - 1];
            state[i] = (state[i] ^ (previous ^ (previous >> 30)).wrapping_mul(1_566_083_941))
                .wrapping_sub(i as u32);
            i = Self::next_seed_index(&mut state, i);
        }
        state[0] = 1 << 31;
        Self {
            state,
            index: STATE_LEN,
        }
    }

    fn next_seed_index(state: &mut [u32; STATE_LEN], index: usize) -> usize {
        if index + 1 == STATE_LEN {
            state[0] = state[STATE_LEN - 1];
            1
        } else {
            index + 1
        }
    }

    fn next_word(&mut self) -> u32 {
        if self.index == STATE_LEN {
            for i in 0..STATE_LEN {
                let upper = self.state[i] & 0x8000_0000;
                let lower = self.state[(i + 1) % STATE_LEN] & 0x7fff_ffff;
                let word = upper | lower;
                self.state[i] = self.state[(i + 397) % STATE_LEN]
                    ^ (word >> 1)
                    ^ if word & 1 == 1 { 0x9908_b0df } else { 0 };
            }
            self.index = 0;
        }

        let mut word = self.state[self.index];
        self.index += 1;
        word ^= word >> 11;
        word ^= (word << 7) & 0x9d2c_5680;
        word ^= (word << 15) & 0xefc6_0000;
        word ^ (word >> 18)
    }

    pub fn random(&mut self) -> f64 {
        let upper = u64::from(self.next_word() >> 5);
        let lower = u64::from(self.next_word() >> 6);
        ((upper << 26) | lower) as f64 / 9_007_199_254_740_992.0
    }

    pub fn getrandbits(&mut self, bits: u32) -> u64 {
        match bits {
            0 => 0,
            1..=32 => u64::from(self.next_word() >> (32 - bits)),
            33..=64 => {
                let lower = u64::from(self.next_word());
                (u64::from(self.next_word() >> (64 - bits)) << 32) | lower
            }
            _ => panic!("Python random bits must fit in u64"),
        }
    }

    pub fn randbelow(&mut self, bound: usize) -> usize {
        assert!(bound > 0, "empty Python random range");
        let bits = usize::BITS - bound.leading_zeros();
        loop {
            let candidate = self.getrandbits(bits) as usize;
            if candidate < bound {
                return candidate;
            }
        }
    }

    pub fn below(&mut self, bound: usize) -> usize {
        self.randbelow(bound)
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for index in (1..items.len()).rev() {
            let selected = self.randbelow(index + 1);
            items.swap(index, selected);
        }
    }

    pub fn sample_indices(&mut self, population: usize, count: usize) -> Vec<usize> {
        assert!(count <= population, "sample exceeds population");
        let mut cutoff = 21_usize;
        if count > 5 {
            let target = count.saturating_mul(3);
            let mut power = 4_usize;
            while power < target && power < usize::MAX {
                power = power.saturating_mul(4);
            }
            cutoff = cutoff.saturating_add(power);
        }
        if population <= cutoff {
            let mut pool: Vec<_> = (0..population).collect();
            return (0..count)
                .map(|_| {
                    let index = self.randbelow(pool.len());
                    pool.swap_remove(index)
                })
                .collect();
        }
        let mut selected = HashSet::with_capacity(count);
        (0..count)
            .map(|_| {
                loop {
                    let index = self.randbelow(population);
                    if selected.insert(index) {
                        break index;
                    }
                }
            })
            .collect()
    }

    pub fn sample<'a, T>(&mut self, items: &'a [T], count: usize) -> Vec<&'a T> {
        self.sample_indices(items.len(), count)
            .into_iter()
            .map(|index| &items[index])
            .collect()
    }
}
