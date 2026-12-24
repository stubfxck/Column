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
   /** Структуры с дешевой генерацией: сетка плотнее. */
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
         // как в игре: иначе наборы вроде зелий на продажу остаются не привязанными
         staticTags.forEach(Registry.PendingTags::apply);
         loaded = layers.replaceFrom(RegistryLayer.WORLDGEN, worldgen).compositeAccess();
         TagLoader.loadTagsForExistingRegistries(resources, loaded).forEach(Registry.PendingTags::apply);
      }
      return loaded;
   }

   record Setup(RandomState rs, NoiseBasedChunkGenerator generator, ChunkGeneratorStructureState state, RegistryAccess.Frozen reg) {}

   /** Измерение эталона: overworld (по умолчанию), nether или the_end (`STRUCT_DIM`). */
   static final String DIM = System.getenv().getOrDefault("STRUCT_DIM", "overworld");

   static net.minecraft.resources.ResourceKey<net.minecraft.world.level.Level> levelKey() {
      return switch (DIM) {
         case "nether" -> net.minecraft.world.level.Level.NETHER;
         case "the_end" -> net.minecraft.world.level.Level.END;
         default -> net.minecraft.world.level.Level.OVERWORLD;
      };
   }

   static net.minecraft.resources.ResourceKey<NoiseGeneratorSettings> settingsKey(String dim) {
      return switch (dim) {
         case "nether" -> NoiseGeneratorSettings.NETHER;
         case "the_end" -> NoiseGeneratorSettings.END;
         default -> NoiseGeneratorSettings.OVERWORLD;
      };
   }

   /** Границы по высоте мира измерения. */
   static net.minecraft.world.level.LevelHeightAccessor heightAccessor() {
      return DIM.equals("overworld") ? net.minecraft.world.level.LevelHeightAccessor.create(-64, 384) : net.minecraft.world.level.LevelHeightAccessor.create(0, 128);
   }

   static Setup setup(long seed) {
      return setup(seed, DIM);
   }

   static Setup setup(long seed, String dim) {
      var reg = registries();
      var biomes = reg.lookupOrThrow(Registries.BIOME);
      net.minecraft.world.level.biome.BiomeSource source;
      if (dim.equals("the_end")) {
         source = net.minecraft.world.level.biome.TheEndBiomeSource.create(biomes);
      } else {
         var preset = dim.equals("nether") ? MultiNoiseBiomeSourceParameterList.Preset.NETHER : MultiNoiseBiomeSourceParameterList.Preset.OVERWORLD;
         var keys = MultiNoiseBiomeSourceParameterList.knownPresets().get(preset);
         List<com.mojang.datafixers.util.Pair<net.minecraft.world.level.biome.Climate.ParameterPoint, Holder<Biome>>> mapped = new ArrayList<>();
         for (var p : keys.values()) mapped.add(com.mojang.datafixers.util.Pair.of(p.getFirst(), (Holder<Biome>)biomes.getOrThrow(p.getSecond())));
         var params = new net.minecraft.world.level.biome.Climate.ParameterList<>(mapped);
         source = MultiNoiseBiomeSource.createFromList(params);
      }
      var settings = reg.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(settingsKey(dim));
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
         var height = heightAccessor();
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
               s.generator().createStructures(s.reg(), s.state(), manager, chunk, templates, levelKey());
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

   /** Менеджер структур над готовым списком стартов: ссылки считаются как `createReferences`. */
   static class ListedStructures extends net.minecraft.world.level.StructureManager {
      final java.util.List<net.minecraft.world.level.levelgen.structure.StructureStart> all;
      ListedStructures(java.util.List<net.minecraft.world.level.levelgen.structure.StructureStart> all, long seed) {
         super(null, new net.minecraft.world.level.levelgen.WorldOptions(seed, true, false), null);
         this.all = all;
      }

      @Override
      public net.minecraft.world.level.levelgen.structure.StructureStart getStructureWithPieceAt(net.minecraft.core.BlockPos pos, net.minecraft.core.HolderSet<net.minecraft.world.level.levelgen.structure.Structure> structures) {
         return net.minecraft.world.level.levelgen.structure.StructureStart.INVALID_START;
      }

      private java.util.Map<Long, java.util.List<net.minecraft.world.level.levelgen.structure.StructureStart>> byChunk;

      @Override
      public java.util.List<net.minecraft.world.level.levelgen.structure.StructureStart> startsForStructure(net.minecraft.core.SectionPos pos,
            net.minecraft.world.level.levelgen.structure.Structure structure) {
         return startsForStructure(pos.chunk(), s -> s == structure);
      }

      /**
       * Как в игре: ссылки на старты чанка собирает `createReferences` (x снаружи, z внутри) в
       * `LongOpenHashSet` по структуре, а старты отдаются в порядке обхода этого множества.
       */
      @Override
      public java.util.List<net.minecraft.world.level.levelgen.structure.StructureStart> startsForStructure(ChunkPos pos,
            java.util.function.Predicate<net.minecraft.world.level.levelgen.structure.Structure> matcher) {
         if (byChunk == null) {
            byChunk = new java.util.HashMap<>();
            for (var start : all) byChunk.computeIfAbsent(start.getChunkPos().pack(), k -> new ArrayList<>()).add(start);
         }
         var refs = new java.util.LinkedHashMap<net.minecraft.world.level.levelgen.structure.Structure, it.unimi.dsi.fastutil.longs.LongOpenHashSet>();
         for (int x = pos.x() - 8; x <= pos.x() + 8; x++) {
            for (int z = pos.z() - 8; z <= pos.z() + 8; z++) {
               long key = ChunkPos.pack(x, z);
               for (var start : byChunk.getOrDefault(key, java.util.List.of())) {
                  if (start.isValid() && matcher.test(start.getStructure())
                     && start.getBoundingBox().intersects(pos.getMinBlockX(), pos.getMinBlockZ(), pos.getMinBlockX() + 15, pos.getMinBlockZ() + 15)) {
                     refs.computeIfAbsent(start.getStructure(), k -> new it.unimi.dsi.fastutil.longs.LongOpenHashSet()).add(key);
                  }
               }
            }
         }
         var out = new ArrayList<net.minecraft.world.level.levelgen.structure.StructureStart>();
         for (var e : refs.entrySet()) {
            var it = e.getValue().iterator();
            while (it.hasNext()) {
               long key = it.nextLong();
               for (var start : byChunk.get(key)) if (start.getStructure() == e.getKey() && start.isValid()) out.add(start);
            }
         }
         return out;
      }
   }

   /** Стадия noise с настоящей бородой: чанки вокруг стартов с подгонкой рельефа. */
   static void beard(BiConsumer<String, long[]> emit) throws ReflectiveOperationException {
      OracleWorld.boot();
      var f = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
      f.setAccessible(true);
      var unsafe = (sun.misc.Unsafe) f.get(null);
      var templates = (net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplateManager) FeatureOracle.structureManager(unsafe);
      int radius = Integer.parseInt(System.getenv().getOrDefault("BEARD_RADIUS", "40"));
      int perStructure = Integer.parseInt(System.getenv().getOrDefault("BEARD_PER", "2"));
      emit.accept("radius", new long[]{radius});
      for (long seed : new long[]{0L, 12345L, -987654321L}) {
         var s = setup(seed);
         var factory = net.minecraft.world.level.chunk.PalettedContainerFactory.create(s.reg());
         var height = heightAccessor();
         var manager = new net.minecraft.world.level.StructureManager(null, new net.minecraft.world.level.levelgen.WorldOptions(seed, true, false), null);
         var all = new ArrayList<net.minecraft.world.level.levelgen.structure.StructureStart>();
         for (int cx = -radius; cx <= radius; cx++) {
            for (int cz = -radius; cz <= radius; cz++) {
               boolean any = false;
               for (var set : s.state().possibleStructureSets()) {
                  if (set.value().placement().isStructureChunk(s.state(), cx, cz)) { any = true; break; }
               }
               if (!any) continue;
               var chunk = new net.minecraft.world.level.chunk.ProtoChunk(new ChunkPos(cx, cz), net.minecraft.world.level.chunk.UpgradeData.EMPTY, height, factory, null);
               s.generator().createStructures(s.reg(), s.state(), manager, chunk, templates, levelKey());
               all.addAll(chunk.getAllStarts().values());
            }
         }
         var listed = new ListedStructures(all, seed);
         var settings = s.reg().lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(settingsKey(DIM)).value();
         var ns = settings.noiseSettings();
         var lava = net.minecraft.world.level.block.Blocks.LAVA.defaultBlockState();
         int seaLevel = settings.seaLevel();
         var lavaStatus = new net.minecraft.world.level.levelgen.Aquifer.FluidStatus(-54, lava);
         var seaStatus = new net.minecraft.world.level.levelgen.Aquifer.FluidStatus(seaLevel, settings.defaultFluid());
         net.minecraft.world.level.levelgen.Aquifer.FluidPicker picker = (x, y, z) -> y < Math.min(-54, seaLevel) ? lavaStatus : seaStatus;
         var reg = s.reg().lookupOrThrow(Registries.STRUCTURE);
         var taken = new java.util.TreeMap<String, Integer>();
         var chunks = new java.util.TreeSet<Long>();
         for (var start : all) {
            if (!start.isValid() || start.getStructure().terrainAdaptation() == net.minecraft.world.level.levelgen.structure.TerrainAdjustment.NONE) continue;
            String id = reg.getKey(start.getStructure()).toString();
            if (taken.merge(id, 1, Integer::sum) > perStructure) continue;
            var bb = start.getBoundingBox();
            int x0 = Math.max(bb.minX() >> 4, (bb.minX() >> 4) + (((bb.maxX() >> 4) - (bb.minX() >> 4)) / 2) - 3) - 1;
            int z0 = Math.max(bb.minZ() >> 4, (bb.minZ() >> 4) + (((bb.maxZ() >> 4) - (bb.minZ() >> 4)) / 2) - 3) - 1;
            for (int x = x0; x <= x0 + 7; x++) for (int z = z0; z <= z0 + 7; z++) chunks.add(ChunkPos.pack(x, z));
         }
         for (var e : taken.entrySet()) emit.accept("cover " + seed + " " + e.getKey(), new long[]{Math.min(e.getValue(), perStructure)});
         for (long key : chunks) {
            var pos = ChunkPos.unpack(key);
            var beard = net.minecraft.world.level.levelgen.Beardifier.forStructuresInChunk(listed, pos);
            if (beard == net.minecraft.world.level.levelgen.Beardifier.EMPTY) continue;
            var filled = Oracle.fillChunk(s.rs(), settings, picker, pos.x(), pos.z(), beard);
            emit.accept("beard " + seed + " " + pos.x() + " " + pos.z(), Oracle.hashSections(filled.states(), ns.minY(), ns.height()).stream().mapToLong(Long::longValue).toArray());
         }
      }
   }

   /** Прямой `Structure.generate` для каждой структуры на сетке чанков (без размещения): покрывает биомы и рельеф. */
   static void forcedStarts(Setup s, long seed, net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplateManager templates,
         int radius, int step, BiConsumer<String, long[]> emit) {
      var registry = s.reg().lookupOrThrow(Registries.STRUCTURE);
      var height = heightAccessor();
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
               var start = holder.value().generate(holder, levelKey(), s.reg(), s.generator(), s.generator().getBiomeSource(), s.rs(), templates, seed,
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
