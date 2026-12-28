//! Последовательности случайных чисел мира (`RandomSequences`): у каждого имени своя, общая для
//! добычи и команды `random`.

use std::sync::{Mutex, MutexGuard, PoisonError};

use column_worldgen::random::{Seed128, XoroshiroRandom};
use column_worldgen::fxhash::FxHashMap;

/// Из чего растет зерно новой последовательности.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Salting {
    pub salt: i32,
    pub world_seed: bool,
    pub name: bool,
}

impl Default for Salting {
    fn default() -> Self {
        Self {
            salt: 0,
            world_seed: true,
            name: true,
        }
    }
}

#[derive(Default)]
struct State {
    defaults: Salting,
    named: FxHashMap<String, XoroshiroRandom>,
}

#[derive(Default)]
pub struct Sequences(Mutex<State>);

/// `RandomSequence.createSequence`.
pub(crate) fn create(world_seed: i64, name: &str, salting: Salting) -> XoroshiroRandom {
    let seed = if salting.world_seed { world_seed } else { 0 } ^ i64::from(salting.salt);
    let mut seed = Seed128::unmixed(seed);
    if salting.name {
        let key = Seed128::from_hash_of(name);
        seed = seed.xor(key.lo, key.hi);
    }
    XoroshiroRandom::from_seed128(seed.mixed())
}

impl Sequences {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Имена уже заведенных последовательностей.
    pub fn names(&self) -> Vec<String> {
        self.state().named.keys().cloned().collect()
    }

    /// Берет из последовательности `name`, заводя ее при первом обращении.
    pub fn draw<T>(
        &self,
        name: &str,
        world_seed: i64,
        take: impl FnOnce(&mut XoroshiroRandom) -> T,
    ) -> T {
        let mut state = self.state();
        let State { defaults, named } = &mut *state;
        if !named.contains_key(name) {
            named.insert(name.to_string(), create(world_seed, name, *defaults));
        }
        let random = named.get_mut(name).expect("только что заведена");
        take(random)
    }

    /// Начинает последовательность заново с названными настройками или общими.
    pub fn reset(&self, name: &str, world_seed: i64, salting: Option<Salting>) {
        let mut state = self.state();
        let salting = salting.unwrap_or(state.defaults);
        let fresh = create(world_seed, name, salting);
        state.named.insert(name.to_string(), fresh);
    }

    /// Забывает все и говорит, сколько их было; `defaults` меняет настройки новых.
    pub fn clear(&self, defaults: Option<Salting>) -> usize {
        let mut state = self.state();
        if let Some(defaults) = defaults {
            state.defaults = defaults;
        }
        let count = state.named.len();
        state.named.clear();
        count
    }
}
