import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.function.BiConsumer;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.LayeredRegistryAccess;
import net.minecraft.core.Registry;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.server.RegistryLayer;
import net.minecraft.tags.TagLoader;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.biome.Biome;
import net.minecraft.world.level.biome.MultiNoiseBiomeSource;
import net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList;
import net.minecraft.world.level.chunk.ChunkGeneratorStructureState;
import net.minecraft.world.level.levelgen.NoiseBasedChunkGenerator;
import net.minecraft.world.level.levelgen.NoiseGeneratorSettings;
import net.minecraft.world.level.levelgen.RandomState;
import net.minecraft.world.level.levelgen.structure.StructureSet;
import net.minecraft.world.level.levelgen.structure.placement.ConcentricRingsStructurePlacement;

/** Эталон размещения и стартов структур настоящим кодом ванили (данные берутся из пака, как на сервере). */
final class StructureOracle {
   static RegistryAccess.Frozen loaded;

   /** Реестры мира из ванильного пака вместе с тегами (биомы структур задаются тегами). */
   static synchronized RegistryAccess.Frozen registries() {
      if (loaded != null) return loaded;
      OracleWorld.boot();
      try (var resources = new net.minecraft.server.packs.resources.MultiPackResourceManager(net.minecraft.server.packs.PackType.SERVER_DATA,
            List.of(net.minecraft.server.packs.repository.ServerPacksSource.createVanillaPackSource()))) {
         LayeredRegistryAccess<RegistryLayer> layers = RegistryLayer.createRegistryAccess();
         var staticTags = TagLoader.loadTagsForExistingRegistries(resources, layers.getLayer(RegistryLayer.STATIC));
         var context = layers.getAccessForLoading(RegistryLayer.WORLDGEN);
         var lookups = TagLoader.buildUpdatedLookups(context, staticTags);
         loaded = RegistryDataLoader.load(resources, lookups, RegistryDataLoader.WORLDGEN_REGISTRIES, Runnable::run).join();
         TagLoader.loadTagsForExistingRegistries(resources, loaded).forEach(Registry.PendingTags::apply);
      }
      return loaded;
   }

   record Setup(RandomState rs, NoiseBasedChunkGenerator generator, ChunkGeneratorStructureState state, RegistryAccess.Frozen reg) {}

   static Setup setup(long seed) {
      var reg = registries();
      var biomes = reg.lookupOrThrow(Registries.BIOME);
      var keys = MultiNoiseBiomeSourceParameterList.knownPresets().get(MultiNoiseBiomeSourceParameterList.Preset.OVERWORLD);
      List<com.mojang.datafixers.util.Pair<net.minecraft.world.level.biome.Climate.ParameterPoint, Holder<Biome>>> mapped = new ArrayList<>();
      for (var p : keys.values()) mapped.add(com.mojang.datafixers.util.Pair.of(p.getFirst(), (Holder<Biome>)biomes.getOrThrow(p.getSecond())));
      var params = new net.minecraft.world.level.biome.Climate.ParameterList<>(mapped);
      var source = MultiNoiseBiomeSource.createFromList(params);
      var settings = reg.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(NoiseGeneratorSettings.OVERWORLD);
      var generator = new NoiseBasedChunkGenerator(source, settings);
      var rs = RandomState.create(settings.value(), reg.lookupOrThrow(Registries.NOISE), seed);
      var state = generator.createState(reg.lookupOrThrow(Registries.STRUCTURE_SET), rs, seed);
      return new Setup(rs, generator, state, reg);
   }

   static void placements(BiConsumer<String, long[]> emit) {
      long[] seeds = {0L, 12345L, -987654321L, 42L};
      int radius = 64;
      for (long seed : seeds) {
         var s = setup(seed);
         var sets = new ArrayList<>(s.state().possibleStructureSets());
         sets.sort((a, b) -> a.unwrapKey().get().identifier().toString().compareTo(b.unwrapKey().get().identifier().toString()));
         for (Holder<StructureSet> set : sets) {
            String name = set.unwrapKey().get().identifier().toString();
            var placement = set.value().placement();
            if (placement instanceof ConcentricRingsStructurePlacement rings) {
               var positions = s.state().getRingPositionsFor(rings);
               long[] v = new long[positions.size() * 2];
               for (int i = 0; i < positions.size(); i++) {
                  v[2 * i] = positions.get(i).x();
                  v[2 * i + 1] = positions.get(i).z();
               }
               emit.accept("rings " + seed + " " + name, v);
               continue;
            }
            List<Long> found = new ArrayList<>();
            for (int cx = -radius; cx <= radius; cx++) {
               for (int cz = -radius; cz <= radius; cz++) {
                  if (placement.isStructureChunk(s.state(), cx, cz)) {
                     found.add((long)cx);
                     found.add((long)cz);
                  }
               }
            }
            emit.accept("placement " + seed + " " + name, found.stream().mapToLong(Long::longValue).toArray());
         }
      }
   }
}
