//! Источник биомов по многомерному шуму (`specs/biomes.md`).

use crate::climate::{ParameterList, Searcher, TargetPoint};
use crate::density::{Graph, Noises, Router};
use crate::overworld_biomes;

/// Выборка климата в точке квартовой сетки: шесть корней роутера.
pub struct ClimateSampler<'a> {
    graph: &'a Graph,
    noises: &'a Noises,
    router: Router,
}

impl<'a> ClimateSampler<'a> {
    pub fn new(graph: &'a Graph, noises: &'a Noises, router: Router) -> Self {
        Self {
            graph,
            noises,
            router,
        }
    }

    /// `Climate.Sampler.sample`: координаты в квартах, значения приводятся к f32 и квантуются.
    pub fn sample(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> TargetPoint {
        let (x, y, z) = (quart_x << 2, quart_y << 2, quart_z << 2);
        let f = |id| self.graph.compute(self.noises, id, x, y, z) as f32;
        let r = &self.router;
        TargetPoint::from_floats(
            f(r.temperature),
            f(r.vegetation),
            f(r.continents),
            f(r.erosion),
            f(r.depth),
            f(r.ridges),
        )
    }
}

/// Биомы по таблице климатических параметров.
pub struct MultiNoiseBiomes {
    list: ParameterList<&'static str>,
}

impl MultiNoiseBiomes {
    pub fn overworld() -> Self {
        Self {
            list: ParameterList::new(overworld_biomes::overworld()),
        }
    }

    pub fn nether() -> Self {
        Self {
            list: ParameterList::new(overworld_biomes::nether()),
        }
    }

    pub fn list(&self) -> &ParameterList<&'static str> {
        &self.list
    }

    pub fn biome_at(
        &self,
        sampler: &ClimateSampler,
        searcher: &mut Searcher,
        quart_x: i32,
        quart_y: i32,
        quart_z: i32,
    ) -> &'static str {
        self.list
            .find(&sampler.sample(quart_x, quart_y, quart_z), searcher)
    }
}
