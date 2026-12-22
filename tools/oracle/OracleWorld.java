import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.HolderGetter;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.registries.Registries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.util.Mth;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.biome.BiomeManager;
import net.minecraft.world.level.biome.Climate;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.ProtoChunk;
import net.minecraft.world.level.chunk.UpgradeData;
import net.minecraft.world.level.chunk.status.ChunkStatus;
import net.minecraft.world.level.levelgen.LegacyRandomSource;
import net.minecraft.world.level.levelgen.NoiseGeneratorSettings;
import net.minecraft.world.level.levelgen.RandomState;
import net.minecraft.world.level.levelgen.RandomSupport;
import net.minecraft.world.level.levelgen.WorldgenRandom;
import net.minecraft.world.level.levelgen.synth.NormalNoise;

/** Мир с настоящими реестрами и настоящим конвейером стадий до карверов (эталон для тестов). */
final class OracleWorld {
   private static boolean booted;

   /** Биомы из реестров с привязанными тегами (структурам нужны теги биомов). */
   static boolean taggedBiomes;

   final long seed;
   final HolderLookup.Provider lookup;
   final net.minecraft.core.Holder<NoiseGeneratorSettings> settingsHolder;
   final NoiseGeneratorSettings settings;
   final net.minecraft.world.level.levelgen.NoiseSettings ns;
   final HolderGetter<NormalNoise.NoiseParameters> noises;
   final HolderLookup.RegistryLookup<net.minecraft.world.level.biome.Biome> biomeKeys;
   final net.minecraft.core.RegistryAccess access;
   final net.minecraft.world.level.chunk.PalettedContainerFactory factory;
   final net.minecraft.world.level.levelgen.NoiseBasedChunkGenerator generator;
   final net.minecraft.world.level.LevelHeightAccessor heightAccessor;
   final net.minecraft.world.level.levelgen.WorldGenerationContext context;
   final net.minecraft.world.level.levelgen.Aquifer.FluidPicker picker;
   final Climate.ParameterList<net.minecraft.resources.ResourceKey<net.minecraft.world.level.biome.Biome>> overworld;
   final RandomState rs;
   /** Источник биомов Энда (только для измерения the_end). */
   net.minecraft.world.level.biome.TheEndBiomeSource endSource;
   final Climate.Sampler sampler;
   final BiomeManager manager;
   final int seaLevel;
   /** Старты структур для бороды (если заданы, стадия noise идет с настоящим `Beardifier`). */
   net.minecraft.world.level.StructureManager beardSource;

   record Gen(ProtoChunk chunk, BlockState[] afterSurface, BlockState[] afterCarvers, BlockState[] stored, Oracle.Filled filled) {}

   /** Отметки постобработки по чанкам из `generate`: их получают и восстановленные из снимка. */
   private final java.util.Map<Long, it.unimi.dsi.fastutil.shorts.ShortList[]> marks = new java.util.HashMap<>();

   /** Загружает реестры и привязывает теги блоков (без них `replaceable` у карверов пуст). */
   static synchronized void boot() {
      if (booted) return;
      SharedConstants.tryDetectVersion();
      Bootstrap.bootStrap();
      try (var resources = new net.minecraft.server.packs.resources.MultiPackResourceManager(net.minecraft.server.packs.PackType.SERVER_DATA,
            List.of(net.minecraft.server.packs.repository.ServerPacksSource.createVanillaPackSource()))) {
         var builtin = net.minecraft.core.RegistryAccess.fromRegistryOfRegistries(net.minecraft.core.registries.BuiltInRegistries.REGISTRY);
         net.minecraft.tags.TagLoader.loadTagsForExistingRegistries(resources, builtin).forEach(net.minecraft.core.Registry.PendingTags::apply);
      }
      // Компоненты предметов (экипировка утопленников и т. п.).
      net.minecraft.core.registries.BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(VanillaRegistries.createLookup())
         .forEach(net.minecraft.core.component.DataComponentInitializers.PendingComponents::apply);
      booted = true;
   }

   /** Измерение: overworld, nether или the_end. */
   final String dim;

   OracleWorld(long seed) {
      this(seed, "overworld");
   }

   OracleWorld(long seed, String dim) {
      boot();
      this.dim = dim;
      this.seed = seed;
      lookup = VanillaRegistries.createLookup();
      settingsHolder = lookup.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(switch (dim) {
         case "nether" -> NoiseGeneratorSettings.NETHER;
         case "the_end" -> NoiseGeneratorSettings.END;
         default -> NoiseGeneratorSettings.OVERWORLD;
      });
      settings = settingsHolder.value();
      noises = lookup.lookupOrThrow(Registries.NOISE);
      ns = settings.noiseSettings();
      biomeKeys = lookup.lookupOrThrow(Registries.BIOME);
      var biomeRegistry = new net.minecraft.core.MappedRegistry<net.minecraft.world.level.biome.Biome>(Registries.BIOME, com.mojang.serialization.Lifecycle.stable());
      biomeKeys.listElements().forEach(h -> biomeRegistry.register(h.key(), h.value(), net.minecraft.core.RegistrationInfo.BUILT_IN));
      biomeRegistry.freeze();
      access = new net.minecraft.core.RegistryAccess.ImmutableRegistryAccess(List.of(biomeRegistry));
      factory = net.minecraft.world.level.chunk.PalettedContainerFactory.create(access);
      generator = new net.minecraft.world.level.levelgen.NoiseBasedChunkGenerator(
         new net.minecraft.world.level.biome.FixedBiomeSource(biomeRegistry.getOrThrow(net.minecraft.world.level.biome.Biomes.PLAINS)), settingsHolder);
      heightAccessor = net.minecraft.world.level.LevelHeightAccessor.create(ns.minY(), ns.height());
      context = new net.minecraft.world.level.levelgen.WorldGenerationContext(generator, heightAccessor);
      seaLevel = settings.seaLevel();
      var lavaStatus = new net.minecraft.world.level.levelgen.Aquifer.FluidStatus(-54, net.minecraft.world.level.block.Blocks.LAVA.defaultBlockState());
      var seaStatus = new net.minecraft.world.level.levelgen.Aquifer.FluidStatus(seaLevel, settings.defaultFluid());
      int sea = seaLevel;
      picker = (x, y, z) -> y < Math.min(-54, sea) ? lavaStatus : seaStatus;
      overworld = net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList.knownPresets()
         .get(dim.equals("nether") ? net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList.Preset.NETHER : net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList.Preset.OVERWORLD);
      if (dim.equals("the_end")) endSource = net.minecraft.world.level.biome.TheEndBiomeSource.create(biomeKeys);
      rs = RandomState.create(settings, noises, seed);
      sampler = rs.sampler();
      net.minecraft.world.level.biome.BiomeManager.NoiseBiomeSource source = this::noiseBiome;
      manager = new BiomeManager(source, BiomeManager.obfuscateSeed(seed));
   }

   /** Менеджер биомов для кода структур: биомы с привязанными тегами (генерация рельефа идет на обычных). */
   private BiomeManager taggedManager;

   BiomeManager regionManager() {
      if (!taggedBiomes) return manager;
      if (taggedManager == null) {
         var tagged = StructureOracle.registries().lookupOrThrow(Registries.BIOME);
         BiomeManager.NoiseBiomeSource source = (qx, qy, qz) -> tagged.getOrThrow(noiseBiome(qx, qy, qz).unwrapKey().orElseThrow());
         taggedManager = new BiomeManager(source, BiomeManager.obfuscateSeed(seed));
      }
      return taggedManager;
   }

   private final java.util.Map<Long, net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome>[]> biomeStore = new java.util.HashMap<>();

   /**
    * Биом квартовой ячейки, как он хранится в чанке. Чанк заполняется один раз в порядке `fillBiomesFromNoise`
    * в новом потоке: R-дерево ванили при равных расстояниях помнит прошлый результат потока, и "свежий"
    * поток делает итог независимым от порядка работы.
    */
   net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome> noiseBiome(int qx, int qy, int qz) {
      int minQ = ns.minY() >> 2;
      int cells = ns.height() >> 2;
      int cy = Mth.clamp(qy, minQ, minQ + cells - 1);
      long key = ((long)(qx >> 2) << 32) | ((qz >> 2) & 0xFFFFFFFFL);
      var arr = biomeStore.get(key);
      if (arr == null) {
         arr = fillBiomes(qx >> 2, qz >> 2);
         biomeStore.put(key, arr);
      }
      return arr[((cy - minQ) << 4) | ((qz & 3) << 2) | (qx & 3)];
   }

   @SuppressWarnings("unchecked")
   private net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome>[] fillBiomes(int cx, int cz) {
      int minQ = ns.minY() >> 2;
      int cells = ns.height() >> 2;
      var out = (net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome>[])new net.minecraft.core.Holder[cells << 4];
      Runnable task = () -> {
         for (int section = 0; section < cells >> 2; section++) {
            int qy0 = minQ + section * 4;
            for (int x = 0; x < 4; x++) {
               for (int y = 0; y < 4; y++) {
                  for (int z = 0; z < 4; z++) {
                     int qx = (cx << 2) + x;
                     int qz = (cz << 2) + z;
                     out[((qy0 + y - minQ) << 4) | (z << 2) | x] = sourceBiome(qx, qy0 + y, qz);
                  }
               }
            }
         }
      };
      var t = new Thread(task);
      t.start();
      try { t.join(); } catch (InterruptedException e) { throw new IllegalStateException(e); }
      return out;
   }

   /** Биом источника в квартовой ячейке (таблица климата или остров Энда). */
   net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome> sourceBiome(int qx, int qy, int qz) {
      if (endSource != null) return endSource.getNoiseBiome(qx, qy, qz, sampler);
      return biomeKeys.getOrThrow(overworld.findValue(sampler.sample(qx, qy, qz)));
   }

   /** Биомы источника в порядке, в котором ваниль сортирует по ним шаги фич. */
   java.util.List<net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome>> possibleBiomes() {
      if (endSource != null) return List.copyOf(endSource.possibleBiomes());
      var out = new java.util.LinkedHashSet<net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome>>();
      for (var pair : overworld.values()) out.add(biomeKeys.getOrThrow(pair.getSecond()));
      return List.copyOf(out);
   }

   /** Стадии noise, surface и carvers одного чанка настоящим кодом. */
   Gen generate(int cx, int cz) {
      var beard = beardSource == null ? net.minecraft.world.level.levelgen.Beardifier.EMPTY
         : net.minecraft.world.level.levelgen.Beardifier.forStructuresInChunk(beardSource, new ChunkPos(cx, cz));
      var filled = Oracle.fillChunk(rs, settings, picker, cx, cz, beard);
      var chunk = new ProtoChunk(new ChunkPos(cx, cz), UpgradeData.EMPTY, heightAccessor, factory, null);
      chunk.setPersistedStatus(ChunkStatus.SURFACE);
      BlockPos.MutableBlockPos pos = new BlockPos.MutableBlockPos();
      for (int i = 0; i < filled.states().length; i++) {
         var st = filled.states()[i];
         if (st.isAir()) continue;
         chunk.setBlockState(pos.set(cx * 16 + (i & 15), ns.minY() + (i >> 8), cz * 16 + ((i >> 4) & 15)), st, 0);
      }
      for (int i : filled.marks()) {
         chunk.markPosForPostProcessing(pos.set(cx * 16 + (i & 15), ns.minY() + (i >> 8), cz * 16 + ((i >> 4) & 15)));
      }
      rs.surfaceSystem().buildSurface(rs, manager, settings.useLegacyRandomSource(), context, chunk, filled.chunk(), settings.surfaceRule(), null);
      var afterSurface = snapshot(chunk, cx, cz);

      var carveContext = new net.minecraft.world.level.levelgen.carver.CarvingContext(generator, access, heightAccessor, filled.chunk(), rs, settings.surfaceRule());
      var carveMask = chunk.getOrCreateCarvingMask();
      var carveRandom = new WorldgenRandom(new LegacyRandomSource(RandomSupport.generateUniqueSeed()));
      for (int ddx = -8; ddx <= 8; ddx++) {
         for (int ddz = -8; ddz <= 8; ddz++) {
            int srcX = cx + ddx;
            int srcZ = cz + ddz;
            var sourceBiome = noiseBiome((srcX * 16) >> 2, 0, (srcZ * 16) >> 2);
            int carverIndex = 0;
            for (var carverHolder : sourceBiome.value().getGenerationSettings().getCarvers()) {
               var carver = carverHolder.value();
               carveRandom.setLargeFeatureSeed(seed + carverIndex, srcX, srcZ);
               if (carver.isStartChunk(carveRandom)) {
                  carver.carve(carveContext, chunk, manager::getBiome, carveRandom, filled.chunk().aquifer(), new ChunkPos(srcX, srcZ), carveMask);
               }
               carverIndex++;
            }
         }
      }
      chunk.setPersistedStatus(ChunkStatus.CARVERS);
      var lists = chunk.getPostProcessing();
      var copy = new it.unimi.dsi.fastutil.shorts.ShortList[lists.length];
      for (int i = 0; i < lists.length; i++) {
         if (lists[i] != null) copy[i] = new it.unimi.dsi.fastutil.shorts.ShortArrayList(lists[i]);
      }
      marks.put(ChunkPos.pack(cx, cz), copy);
      return new Gen(chunk, afterSurface, snapshot(chunk, cx, cz), stored(chunk), filled);
   }

   /** Новый `ProtoChunk` со статусом carvers из снимка блоков (для повторных прогонов стадий после). */
   ProtoChunk restore(int cx, int cz, BlockState[] states) {
      var chunk = new ProtoChunk(new ChunkPos(cx, cz), UpgradeData.EMPTY, heightAccessor, factory, null);
      chunk.setPersistedStatus(ChunkStatus.SURFACE);
      BlockPos.MutableBlockPos pos = new BlockPos.MutableBlockPos();
      for (int i = 0; i < states.length; i++) {
         if (states[i].is(net.minecraft.world.level.block.Blocks.AIR)) continue;
         chunk.setBlockState(pos.set(cx * 16 + (i & 15), ns.minY() + (i >> 8), cz * 16 + ((i >> 4) & 15)), states[i], 0);
      }
      chunk.setPersistedStatus(ChunkStatus.CARVERS);
      var lists = marks.get(ChunkPos.pack(cx, cz));
      if (lists != null) {
         for (int i = 0; i < lists.length; i++) {
            if (lists[i] != null) chunk.addPackedPostProcess(lists[i], i);
         }
      }
      return chunk;
   }

   /** Чанки для проверок: по одному на каждый целевой биом (если найден) плюс заданные. */
   java.util.List<Long> pickChunks(String[] targets, int[][] extras) {
      java.util.LinkedHashSet<Long> picked = new java.util.LinkedHashSet<>();
      java.util.Map<String, long[]> found = new java.util.LinkedHashMap<>();
      for (int step = 0; step < 6000 && found.size() < targets.length; step++) {
         // Сетка 96 блоков вокруг начала координат.
         long sx = ((step * 7919L) % 257) - 128;
         long sz = ((step * 104729L) % 263) - 131;
         for (int qy : new int[]{16, 36}) {
            String b = sourceBiome((int)(sx * 24), qy, (int)(sz * 24)).unwrapKey().orElseThrow().identifier().getPath();
            for (String t : targets) {
               if (t.equals(b) && !found.containsKey(t)) {
                  found.put(t, new long[]{(sx * 96) >> 4, (sz * 96) >> 4});
               }
            }
         }
      }
      System.err.println("seed " + seed + ": найдено " + found.keySet());
      for (var e : found.entrySet()) picked.add(((long)(int)e.getValue()[0] << 32) | ((long)(int)e.getValue()[1] & 0xFFFFFFFFL));
      for (int[] extra : extras) picked.add(((long)extra[0] << 32) | ((long)extra[1] & 0xFFFFFFFFL));
      return new java.util.ArrayList<>(picked);
   }

   /** Состояния, как они лежат в секциях: `getBlockState` у секции из одного воздуха отдает `air` вместо `cave_air`. */
   private BlockState[] stored(ProtoChunk chunk) {
      var out = new BlockState[ns.height() * 256];
      for (int i = 0; i < out.length; i++) {
         int y = i >> 8;
         out[i] = chunk.getSection(y >> 4).getBlockState(i & 15, y & 15, (i >> 4) & 15);
      }
      return out;
   }

   private BlockState[] snapshot(ProtoChunk chunk, int cx, int cz) {
      var out = new BlockState[ns.height() * 256];
      BlockPos.MutableBlockPos pos = new BlockPos.MutableBlockPos();
      for (int i = 0; i < out.length; i++) {
         out[i] = chunk.getBlockState(pos.set(cx * 16 + (i & 15), ns.minY() + (i >> 8), cz * 16 + ((i >> 4) & 15)));
      }
      return out;
   }
}
