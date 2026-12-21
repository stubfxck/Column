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
   /** Структуры с дешёвой генерацией: сетка плотнее. */
   static final java.util.Set<String> CHEAP = java.util.Set.of("minecraft:mansion", "minecraft:monument", "minecraft:buried_treasure", "minecraft:desert_pyramid", "minecraft:jungle_pyramid", "minecraft:swamp_hut", "minecraft:igloo",
      "minecraft:shipwreck", "minecraft:shipwreck_beached", "minecraft:ocean_ruin_cold", "minecraft:ocean_ruin_warm", "minecraft:ruined_portal", "minecraft:ruined_portal_desert",
      "minecraft:ruined_portal_jungle", "minecraft:ruined_portal_mountain", "minecraft:ruined_portal_nether", "minecraft:ruined_portal_ocean", "minecraft:ruined_portal_swamp", "minecraft:nether_fossil");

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
         var worldgen = RegistryDataLoader.load(resources, lookups, RegistryDataLoader.WORLDGEN_REGISTRIES, Runnable::run).join();
         loaded = layers.replaceFrom(RegistryLayer.WORLDGEN, worldgen).compositeAccess();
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

   /** Старты структур: настоящий `ChunkGenerator.createStructures` по каждому структурному чанку. */
   static void starts(BiConsumer<String, long[]> emit) throws ReflectiveOperationException {
      OracleWorld.boot();
      var f = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
      f.setAccessible(true);
      var unsafe = (sun.misc.Unsafe) f.get(null);
      var templates = (net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplateManager) FeatureOracle.structureManager(unsafe);
      long[] seeds = {0L, 12345L, -987654321L};
      int radius = Integer.parseInt(System.getenv().getOrDefault("STRUCT_RADIUS", "48"));
      emit.accept("radius", new long[]{radius});
      int forcedRadius = 36;
      int forcedStep = 6;
      for (long seed : seeds) {
         var s = setup(seed);
         var factory = net.minecraft.world.level.chunk.PalettedContainerFactory.create(s.reg());
         var height = net.minecraft.world.level.LevelHeightAccessor.create(-64, 384);
         forcedStarts(s, seed, templates, forcedRadius, forcedStep, emit);
         var manager = new net.minecraft.world.level.StructureManager(null, new net.minecraft.world.level.levelgen.WorldOptions(seed, true, false), null);
         boolean forcedOnly = "forced".equals(System.getenv("STRUCT_ONLY"));
         for (int cx = -radius; cx <= radius && !forcedOnly; cx++) {
            for (int cz = -radius; cz <= radius; cz++) {
               boolean any = false;
               for (var set : s.state().possibleStructureSets()) {
                  if (set.value().placement().isStructureChunk(s.state(), cx, cz)) { any = true; break; }
               }
               if (!any) continue;
               var chunk = new net.minecraft.world.level.chunk.ProtoChunk(new ChunkPos(cx, cz), net.minecraft.world.level.chunk.UpgradeData.EMPTY, height, factory, null);
               s.generator().createStructures(s.reg(), s.state(), manager, chunk, templates, net.minecraft.world.level.Level.OVERWORLD);
               var entries = new ArrayList<>(chunk.getAllStarts().entrySet());
               entries.sort((a, b) -> s.reg().lookupOrThrow(Registries.STRUCTURE).getKey(a.getKey()).toString().compareTo(s.reg().lookupOrThrow(Registries.STRUCTURE).getKey(b.getKey()).toString()));
               for (var e : entries) {
                  var start = e.getValue();
                  if (!start.isValid()) continue;
                  String id = s.reg().lookupOrThrow(Registries.STRUCTURE).getKey(e.getKey()).toString();
                  var bb = start.getBoundingBox();
                  var pieces = start.getPieces();
                  long hash = 0;
                  for (var piece : pieces) {
                     var pb = piece.getBoundingBox();
                     var type = net.minecraft.core.registries.BuiltInRegistries.STRUCTURE_PIECE.getKey(piece.getType()).toString();
                     var dir = piece.getOrientation();
                     long[] fields = {type.hashCode(), pb.minX(), pb.minY(), pb.minZ(), pb.maxX(), pb.maxY(), pb.maxZ(), dir == null ? -1 : dir.ordinal(), piece.getGenDepth()};
                     for (long v : fields) hash = hash * 1000003L + v;
                  }
                  emit.accept("start " + seed + " " + cx + " " + cz + " " + id, new long[]{bb.minX(), bb.minY(), bb.minZ(), bb.maxX(), bb.maxY(), bb.maxZ(), pieces.size(), hash});
                  for (int i = 0; i < pieces.size() && System.getenv("STRUCT_PIECES") != null; i++) {
                     var piece = pieces.get(i);
                     var pb = piece.getBoundingBox();
                     var type = net.minecraft.core.registries.BuiltInRegistries.STRUCTURE_PIECE.getKey(piece.getType());
                     var dir = piece.getOrientation();
                     emit.accept("piece " + seed + " " + cx + " " + cz + " " + id + " " + i + " " + type,
                        new long[]{pb.minX(), pb.minY(), pb.minZ(), pb.maxX(), pb.maxY(), pb.maxZ(), dir == null ? -1 : dir.ordinal(), piece.getGenDepth()});
                  }
               }
            }
         }
      }
   }

   /** Прямой `Structure.generate` для каждой структуры на сетке чанков (без размещения): покрывает биомы и рельеф. */
   static void forcedStarts(Setup s, long seed, net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplateManager templates,
         int radius, int step, BiConsumer<String, long[]> emit) {
      var registry = s.reg().lookupOrThrow(Registries.STRUCTURE);
      var height = net.minecraft.world.level.LevelHeightAccessor.create(-64, 384);
      var only = System.getenv("FORCED_IDS");
      var ids = new ArrayList<String>();
      registry.listElements().forEach(h -> ids.add(h.key().identifier().toString()));
      java.util.Collections.sort(ids);
      for (String id : ids) {
         if (only != null && !java.util.List.of(only.split(",")).contains(id)) continue;
         var holder = registry.get(net.minecraft.resources.ResourceKey.create(Registries.STRUCTURE, net.minecraft.resources.Identifier.parse(id))).get();
         int stepHere = CHEAP.contains(id) ? 2 : step;
         var at = System.getenv("FORCED_AT");
         if (at != null && !at.startsWith(seed + ",")) continue;
         emit.accept("fgrid " + seed + " " + id, new long[]{radius, stepHere});
         for (int cx = -radius; cx <= radius; cx += stepHere) {
            for (int cz = -radius; cz <= radius; cz += stepHere) {
               if (at != null && !at.equals(seed + "," + cx + "," + cz)) continue;
               var start = holder.value().generate(holder, net.minecraft.world.level.Level.OVERWORLD, s.reg(), s.generator(), s.generator().getBiomeSource(), s.rs(), templates, seed,
                  new ChunkPos(cx, cz), 0, height, b -> holder.value().biomes().contains(b));
               if (!start.isValid()) continue;
               var bb = start.getBoundingBox();
               var pieces = start.getPieces();
               long hash = 0;
               for (var piece : pieces) {
                  var pb = piece.getBoundingBox();
                  var type = net.minecraft.core.registries.BuiltInRegistries.STRUCTURE_PIECE.getKey(piece.getType()).toString();
                  var dir = piece.getOrientation();
                  long[] fields = {type.hashCode(), pb.minX(), pb.minY(), pb.minZ(), pb.maxX(), pb.maxY(), pb.maxZ(), dir == null ? -1 : dir.ordinal(), piece.getGenDepth()};
                  for (long v : fields) hash = hash * 1000003L + v;
               }
               if (at != null) {
                  int n = 0;
                  for (var piece : pieces) {
                     var pb = piece.getBoundingBox();
                     String extra = piece instanceof net.minecraft.world.level.levelgen.structure.PoolElementStructurePiece pe
                        ? pe.getRotation() + " " + pe.getPosition().toShortString() + " " + pe.getElement() : "";
                     System.out.println("PIECE " + (n++) + " [" + pb.minX() + "," + pb.minY() + "," + pb.minZ() + " .. " + pb.maxX() + "," + pb.maxY() + "," + pb.maxZ() + "] " + extra);
                  }
               }
               emit.accept("fstart " + seed + " " + cx + " " + cz + " " + id, new long[]{bb.minX(), bb.minY(), bb.minZ(), bb.maxX(), bb.maxY(), bb.maxZ(), pieces.size(), hash});
            }
         }
      }
   }
}
