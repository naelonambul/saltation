use anyhow::{Result, ensure};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    N1,
    N2,
    N3,
    Unknown,
}

impl From<&str> for Scenario {
    fn from(value: &str) -> Self {
        match value {
            "n1" => Self::N1,
            "n2" => Self::N2,
            "n3" => Self::N3,
            _ => Self::Unknown,
        }
    }
}

pub(crate) struct PairPicker {
    scenario: Scenario,
    count: usize,
    rng: PythonRandom,
}

impl PairPicker {
    pub(crate) fn new(scenario: &str, count: usize) -> Self {
        let scenario = Scenario::from(scenario);
        Self {
            scenario,
            count,
            rng: PythonRandom::seeded(if scenario == Scenario::N3 { 99 } else { 42 }),
        }
    }

    pub(super) fn validate(&self, scenario: &str, count: usize) -> Result<()> {
        ensure!(
            self.scenario != Scenario::Unknown && self.scenario == Scenario::from(scenario),
            "invalid workload scenario"
        );
        ensure!(count >= 2 && self.count == count, "invalid actor count");
        Ok(())
    }

    pub(super) fn pick(&mut self, seq: usize) -> (usize, usize) {
        if self.scenario == Scenario::N2 {
            return (1 + seq % (self.count - 1), 0);
        }
        let sender = self.rng.below(self.count);
        let receiver = self.rng.below(self.count - 1);
        (sender, receiver + usize::from(receiver >= sender))
    }
}

const STATE_LEN: usize = 624;

struct PythonRandom {
    state: [u32; STATE_LEN],
    index: usize,
}

impl PythonRandom {
    fn seeded(seed: u32) -> Self {
        let mut state = [0_u32; STATE_LEN];
        state[0] = 19_650_218;
        for i in 1..STATE_LEN {
            let previous = state[i - 1];
            state[i] = (previous ^ (previous >> 30))
                .wrapping_mul(1_812_433_253)
                .wrapping_add(i as u32);
        }

        let mut i = 1;
        for _ in 0..STATE_LEN {
            let previous = state[i - 1];
            state[i] = (state[i] ^ (previous ^ (previous >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(seed);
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

    fn below(&mut self, bound: usize) -> usize {
        let bits = usize::BITS - bound.leading_zeros();
        loop {
            let word = self.next_word();
            let candidate = if bits <= 32 {
                u64::from(word >> (32 - bits))
            } else {
                (u64::from(self.next_word() >> (64 - bits)) << 32) | u64::from(word)
            } as usize;
            if candidate < bound {
                return candidate;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_pair_selection_and_n3_rng_continuity() {
        let mut n1 = PairPicker::new("n1", 256);
        assert_eq!(
            (0..6).map(|seq| n1.pick(seq)).collect::<Vec<_>>(),
            [
                (57, 6),
                (140, 62),
                (114, 35),
                (52, 174),
                (44, 152),
                (216, 8)
            ]
        );

        let mut n3 = PairPicker::new("n3", 17);
        assert_eq!(
            (0..4).map(|seq| n3.pick(seq)).collect::<Vec<_>>(),
            [(12, 13), (6, 5), (7, 8), (4, 2)]
        );
        assert_eq!(
            (0..4).map(|seq| n3.pick(seq)).collect::<Vec<_>>(),
            [(8, 13), (16, 2), (15, 6), (13, 6)]
        );

        for seq in 8..=1_000 {
            let expected = match seq {
                100 => Some((12, 5)),
                311 => Some((12, 8)),
                624 => Some((15, 10)),
                1_000 => Some((16, 9)),
                _ => None,
            };
            let pair = n3.pick(seq);
            if let Some(expected) = expected {
                assert_eq!(pair, expected, "pair {seq}");
            }
        }

        let mut n2 = PairPicker::new("n2", 4);
        assert_eq!(
            [0, 2, 3, 4].map(|seq| n2.pick(seq)),
            [(1, 0), (3, 0), (1, 0), (2, 0)]
        );
    }
}
