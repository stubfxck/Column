import java.io.IOException;
import java.nio.file.Path;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Holder;
import net.minecraft.core.SectionPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.world.level.WorldGenLevel;
import net.minecraft.world.level.biome.Biome;
import net.minecraft.world.level.biome.FeatureSorter;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.ProtoChunk;
import net.minecraft.world.level.levelgen.Heightmap;
import net.minecraft.world.level.levelgen.WorldgenRandom;
import net.minecraft.world.level.levelgen.XoroshiroRandomSource;
import net.minecraft.world.level.levelgen.RandomSupport;
import net.minecraft.world.level.levelgen.feature.ConfiguredFeature;
import net.minecraft.world.level.levelgen.placement.PlacedFeature;

/** Настоящая стадия features (`ChunkGenerator.applyBiomeDecoration` без структур) на области 3x3 чанков. */
final class FeatureOracle {
   /** Наборы типов фич, которые уже реализованы в Rust; для каждого набора пишется свой эталон. */
   private static final Map<BlockState, Long> NAME_CACHE = new IdentityHashMap<>();

   static long stateHash(BlockState s) {
      return NAME_CACHE.computeIfAbsent(s, st -> (long)fullName(st).hashCode());
   }

   static String fullName(BlockState state) {
      StringBuilder sb = new StringBuilder(BuiltInRegistries.BLOCK.getKey(state.getBlock()).toString());
      var props = new java.util.TreeMap<String, String>();
      for (var p : state.getProperties()) {
         props.put(p.getName(), ((net.minecraft.world.level.block.state.properties.Property)p).getName(state.getValue((net.minecraft.world.level.block.state.properties.Property)p)));
      }
      if (!props.isEmpty()) {
         sb.append('[');
         boolean first = true;
         for (var e : props.entrySet()) {
            if (!first) sb.append(',');
            first = false;
            sb.append(e.getKey()).append('=').append(e.getValue());
         }
         sb.append(']');
      }
      return sb.toString();
   }

   /** Хеш секций по полным состояниям (имя и свойства). */
   /**
    * Дописывает к `hashes` с места `at` хеши отметок постобработки, тиков блоков и тиков жидкостей
    * чанков 3x3 вокруг центра: важны и состав, и порядок.
    */
   static void metaHashes(Region region, int cx, int cz, long[] hashes, int at) {
      int n = 0;
      for (int dz = -1; dz <= 1; dz++) {
         for (int dx = -1; dx <= 1; dx++, n++) {
            var chunk = region.chunk(cx + dx, cz + dz);
            long marks = 0;
            var lists = chunk.getPostProcessing();
            for (int s = 0; s < lists.length; s++) {
               if (lists[s] == null) continue;
               for (short packed : lists[s]) marks = marks * 1000003L + (((long)s << 16) | (packed & 0xffff)) + 1;
            }
            var ticks = chunk.getTicksForSerialization(0);
            long blocks = 0;
            for (var t : ticks.blocks()) blocks = blocks * 1000003L + tickHash(t.pos(), BuiltInRegistries.BLOCK.getKey(t.type()).toString());
            long fluids = 0;
            for (var t : ticks.fluids()) fluids = fluids * 1000003L + tickHash(t.pos(), BuiltInRegistries.FLUID.getKey(t.type()).toString());
            hashes[at + n] = marks;
            hashes[at + 9 + n] = blocks;
            hashes[at + 18 + n] = fluids;
         }
      }
   }

   private static long tickHash(BlockPos pos, String type) {
      return (((long)pos.getX() * 1000003L + pos.getY()) * 1000003L + pos.getZ()) * 1000003L + type.hashCode();
   }

   static long[] hashSectionsFull(ProtoChunk chunk, int minY, int height) {
      long[] hashes = new long[height / 16];
      BlockPos.MutableBlockPos pos = new BlockPos.MutableBlockPos();
      int cx = chunk.getPos().x();
      int cz = chunk.getPos().z();
      for (int i = 0; i < height * 256; i++) {
         int y = i >> 8;
         int idx = ((y & 15) << 8) | (i & 255);
         BlockState st = chunk.getBlockState(pos.set(cx * 16 + (i & 15), minY + y, cz * 16 + ((i >> 4) & 15)));
         hashes[y >> 4] += stateHash(st) * (idx * 2L + 1) * 0x9E3779B97F4A7C15L;
      }
      return hashes;
   }

   static final class Region implements InvocationHandler {
      final OracleWorld w;
      final int centerX;
      final int centerZ;
      final Map<Long, ProtoChunk> chunks = new HashMap<>();
      /** Сущности, которые поставил код ванили, по порядку. */
      final java.util.List<net.minecraft.world.entity.Entity> spawned = new java.util.ArrayList<>();
      final net.minecraft.util.RandomSource random;

      Region(OracleWorld w, int centerX, int centerZ) {
         this.w = w;
         this.centerX = centerX;
         this.centerZ = centerZ;
         this.random = w.rs.getOrCreateRandomFactory(net.minecraft.resources.Identifier.withDefaultNamespace("worldgen_region_random"))
            .at(new BlockPos(centerX * 16, 0, centerZ * 16));
      }

      static long key(int x, int z) {
         return ((long)x << 32) | (z & 0xFFFFFFFFL);
      }

      ProtoChunk chunk(int cx, int cz) {
         var c = chunks.get(key(cx, cz));
         if (c == null) throw new IllegalStateException("чанк вне области: " + cx + "," + cz);
         return c;
      }

      boolean withinWriteZone(int cx, int cz) {
         return Math.abs(centerX - cx) <= 1 && Math.abs(centerZ - cz) <= 1;
      }

      WorldGenLevel level() {
         return (WorldGenLevel)Proxy.newProxyInstance(FeatureOracle.class.getClassLoader(), new Class<?>[]{WorldGenLevel.class}, this);
      }

      @Override
      public Object invoke(Object proxy, Method m, Object[] a) throws Throwable {
         switch (m.getName()) {
            case "getBlockState": {
               BlockPos p = (BlockPos)a[0];
               return chunk(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ())).getBlockState(p);
            }
            case "getFluidState": {
               BlockPos p = (BlockPos)a[0];
               return chunk(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ())).getFluidState(p);
            }
            case "getChunk":
               if (a.length == 2 && a[0] instanceof Integer) return chunk((Integer)a[0], (Integer)a[1]);
               break;
            case "ensureCanWrite": {
               BlockPos p = (BlockPos)a[0];
               return withinWriteZone(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ()));
            }
            case "setBlock": {
               BlockPos p = (BlockPos)a[0];
               if (!withinWriteZone(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ()))) return false;
               var target = chunk(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ()));
               var old = target.setBlockState(p, (BlockState)a[1], (Integer)a[2]);
               // Как `WorldGenRegion.setBlock` для прото-чанка: заготовка DUMMY вместо настоящей блок-сущности.
               if (((BlockState)a[1]).hasBlockEntity()) {
                  var nbt = new net.minecraft.nbt.CompoundTag();
                  nbt.putInt("x", p.getX());
                  nbt.putInt("y", p.getY());
                  nbt.putInt("z", p.getZ());
                  nbt.putString("id", "DUMMY");
                  target.setBlockEntityNbt(nbt);
               } else if (old != null && old.hasBlockEntity()) {
                  target.removeBlockEntity(p);
               }
               // Грибы, песок душ и магма ждут постобработки, если запись не с флагом 16.
               if (((Integer)a[2] & 16) == 0) {
                  var mark = ((BlockState)a[1]).getPostProcessPos((WorldGenLevel)proxy, p);
                  if (mark != null) target.markPosForPostProcessing(mark);
               }
               return true;
            }
            case "getHeight":
               if (a != null && a.length == 3) {
                  int x = (Integer)a[1];
                  int z = (Integer)a[2];
                  return chunk(SectionPos.blockToSectionCoord(x), SectionPos.blockToSectionCoord(z)).getHeight((Heightmap.Types)a[0], x & 15, z & 15) + 1;
               }
               return w.ns.height();
            case "getMinY":
               return w.ns.minY();
            case "getSeed":
               return w.seed;
            case "getSeaLevel":
               return w.seaLevel;
            case "getRandom":
               return random;
            case "getBiomeManager":
               return w.regionManager();
            case "nextSubTickCount":
            case "getGameTime":
               return 0L;
            case "getFluidTicks":
               return new net.minecraft.world.ticks.WorldGenTickAccess<net.minecraft.world.level.material.Fluid>(
                  p -> chunk(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ())).getFluidTicks());
            case "getBlockTicks":
               return new net.minecraft.world.ticks.WorldGenTickAccess<net.minecraft.world.level.block.Block>(
                  p -> chunk(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ())).getBlockTicks());
            case "isStateAtPosition": {
               BlockPos p = (BlockPos)a[0];
               @SuppressWarnings("unchecked")
               var pred = (java.util.function.Predicate<BlockState>)a[1];
               return pred.test(chunk(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ())).getBlockState(p));
            }
            case "isFluidAtPosition": {
               BlockPos p = (BlockPos)a[0];
               @SuppressWarnings("unchecked")
               var pred = (java.util.function.Predicate<net.minecraft.world.level.material.FluidState>)a[1];
               return pred.test(chunk(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ())).getFluidState(p));
            }
            case "getBrightness":
            case "getRawBrightness":
               // Свет чанка в стадии FEATURES еще не посчитан: яркость везде 0.
               return 0;
            case "getBlockEntity": {
               if (a.length != 1) break;
               // `WorldGenRegion.getBlockEntity`: блок-сущность создается из заготовки DUMMY.
               BlockPos p = (BlockPos)a[0];
               var chunk = chunk(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ()));
               var existing = chunk.getBlockEntity(p);
               if (existing != null) return existing;
               var tag = chunk.getBlockEntityNbt(p);
               var state = chunk.getBlockState(p);
               if (tag != null && "DUMMY".equals(tag.getStringOr("id", "")) && state.hasBlockEntity()) {
                  var created = ((net.minecraft.world.level.block.EntityBlock)state.getBlock()).newBlockEntity(p, state);
                  if (created != null) {
                     chunk.setBlockEntity(created);
                     return created;
                  }
               }
               return null;
            }
            case "setCurrentlyGenerating":
            case "playSound":
            case "levelEvent":
            case "gameEvent":
               return null;
            case "registryAccess":
               return OracleWorld.taggedBiomes ? StructureOracle.registries() : registryAccessStub(w);
            case "getLevel":
               return serverLevelStub(w);
            case "enabledFeatures":
               return net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS;
            case "environmentAttributes":
               return net.minecraft.world.attribute.EnvironmentAttributeReader.EMPTY;
            case "getCurrentDifficultyAt":
               return new net.minecraft.world.DifficultyInstance(net.minecraft.world.Difficulty.NORMAL, 0L, 0L, 0.0F);
            case "addFreshEntityWithPassengers":
            case "addFreshEntity":
               spawned.add((net.minecraft.world.entity.Entity) a[0]);
               return true;
            case "isClientSide":
               return false;
            case "hashCode":
               return System.identityHashCode(proxy);
            case "equals":
               return proxy == a[0];
            case "toString":
               return "OracleRegion";
            default:
               break;
         }
         if (m.isDefault()) return InvocationHandler.invokeDefault(proxy, m, a);
         throw new UnsupportedOperationException("WorldGenLevel." + m.getName());
      }
   }

   /** `RegistryAccess` с единственным реестром: `lookup(key).get(ключ записи)` отдает записи ванили. */
   @SuppressWarnings("unchecked")
   static Object registryAccessStub(OracleWorld w) {
      return Proxy.newProxyInstance(FeatureOracle.class.getClassLoader(), new Class<?>[]{net.minecraft.core.RegistryAccess.class}, (p, m, a) -> {
         if (m.getName().equals("lookup")) {
            var lookup = w.lookup.lookup((net.minecraft.resources.ResourceKey) a[0]).orElseThrow();
            Object registry = Proxy.newProxyInstance(FeatureOracle.class.getClassLoader(), new Class<?>[]{net.minecraft.core.Registry.class}, (p2, m2, a2) -> {
               if (m2.getName().equals("get") && a2.length == 1 && a2[0] instanceof net.minecraft.resources.ResourceKey) {
                  return ((net.minecraft.core.HolderLookup.RegistryLookup) lookup).get((net.minecraft.resources.ResourceKey) a2[0]);
               }
               throw new UnsupportedOperationException("Registry." + m2.getName());
            });
            return java.util.Optional.of(registry);
         }
         if (m.isDefault()) return InvocationHandler.invokeDefault(p, m, a);
         throw new UnsupportedOperationException("RegistryAccess." + m.getName());
      });
   }

   /** `ServerLevel` без инициализации: цепочка `getChunkSource().getGenerator()` отдает генератор мира. */
   static Object serverLevelStub(OracleWorld w) {
      try {
         var f = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
         f.setAccessible(true);
         var u = (sun.misc.Unsafe) f.get(null);
         Object context = new net.minecraft.world.level.chunk.status.WorldGenContext(null, w.generator, null, null, null, null);
         Object chunkMap = u.allocateInstance(net.minecraft.server.level.ChunkMap.class);
         setField(u, chunkMap, "worldGenContext", context);
         setField(u, chunkMap, "entityMap", new it.unimi.dsi.fastutil.ints.Int2ObjectOpenHashMap<>());
         Object cache = u.allocateInstance(net.minecraft.server.level.ServerChunkCache.class);
         setField(u, cache, "chunkMap", chunkMap);
         Object level = u.allocateInstance(net.minecraft.server.level.ServerLevel.class);
         setField(u, level, "chunkSource", cache);
         Object server = u.allocateInstance(net.minecraft.server.dedicated.DedicatedServer.class);
         setField(u, server, "structureTemplateManager", structureManager(u));
         Object genSettings = u.allocateInstance(net.minecraft.world.level.levelgen.WorldGenSettings.class);
         setField(u, genSettings, "options", new net.minecraft.world.level.levelgen.WorldOptions(w.seed, true, false));
         setField(u, server, "worldGenSettings", genSettings);
         Object worldData = Proxy.newProxyInstance(FeatureOracle.class.getClassLoader(), new Class<?>[]{net.minecraft.world.level.storage.WorldData.class}, (p, m, args) -> {
            if (m.getName().equals("enabledFeatures")) return net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS;
            throw new UnsupportedOperationException("WorldData." + m.getName());
         });
         setField(u, server, "worldData", worldData);
         setField(u, level, "server", server);
         Object levelData = Proxy.newProxyInstance(FeatureOracle.class.getClassLoader(), new Class<?>[]{net.minecraft.world.level.storage.LevelData.class}, (p, m, args) -> {
            if (m.getName().equals("getDifficulty")) return net.minecraft.world.Difficulty.NORMAL;
            var rt = m.getReturnType();
            if (rt == long.class) return 0L;
            if (rt == int.class) return 0;
            if (rt == boolean.class) return false;
            if (rt == float.class) return 0.0F;
            if (rt == double.class) return 0.0;
            if (!rt.isPrimitive()) return null;
            throw new UnsupportedOperationException("LevelData." + m.getName());
         });
         setField(u, level, "levelData", levelData);
         setField(u, level, "structureManager", new StructureOracle.ListedStructures(new java.util.ArrayList<>(), w.seed));
         setField(u, level, "registryAccess", StructureOracle.registries());
         // жителю при создании нужны расписания: пустая система отдает значения по умолчанию
         setField(u, level, "environmentAttributes", net.minecraft.world.attribute.EnvironmentAttributeSystem.builder().build());
         return level;
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   private static Object structureManager;

   /** `StructureTemplateManager` поверх ресурсов ванили: шаблоны читаются из серверного пака. */
   static synchronized Object structureManager(sun.misc.Unsafe u) throws ReflectiveOperationException {
      if (structureManager == null) {
         var resources = new net.minecraft.server.packs.resources.MultiPackResourceManager(net.minecraft.server.packs.PackType.SERVER_DATA,
            java.util.List.of(net.minecraft.server.packs.repository.ServerPacksSource.createVanillaPackSource()));
         var source = new net.minecraft.world.level.levelgen.structure.templatesystem.loader.ResourceManagerTemplateSource(
            net.minecraft.util.datafix.DataFixers.getDataFixer(), net.minecraft.core.registries.BuiltInRegistries.BLOCK, resources,
            net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplateManager.WORLD_STRUCTURE_LISTER);
         Object manager = u.allocateInstance(net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplateManager.class);
         setField(u, manager, "structureRepository", new java.util.concurrent.ConcurrentHashMap<>());
         setField(u, manager, "sources", java.util.List.of(source));
         structureManager = manager;
      }
      return structureManager;
   }

   static void setField(sun.misc.Unsafe u, Object target, String name, Object value) throws ReflectiveOperationException {
      var owner = target.getClass();
      java.lang.reflect.Field field = null;
      while (field == null) {
         try {
            field = owner.getDeclaredField(name);
         } catch (NoSuchFieldException e) {
            owner = owner.getSuperclass();
            if (owner == null) throw e;
         }
      }
      u.putObject(target, u.objectFieldOffset(field), value);
   }

   /** Размещенные фичи по идентификатору (для пропуска еще не портированных). */
   static java.util.Map<PlacedFeature, String> idsOf(OracleWorld w) {
      var ids = new IdentityHashMap<PlacedFeature, String>();
      w.lookup.lookupOrThrow(net.minecraft.core.registries.Registries.PLACED_FEATURE).listElements()
         .forEach(h -> ids.put(h.value(), h.key().identifier().toString()));
      return ids;
   }

   /** Декорирует центральный чанк по правилам `applyBiomeDecoration`, пропуская фичи вне набора. */
   static void decorate(OracleWorld w, Region region, Set<String> skip) {
      var generator = w.generator;
      var ids = idsOf(w);
      var biomes = w.possibleBiomes();
      List<FeatureSorter.StepFeatureData> featureList = FeatureSorter.buildFeaturesPerStep(biomes, b -> b.value().getGenerationSettings().features(), true);
      var level = region.level();
      int cx = region.centerX;
      int cz = region.centerZ;
      BlockPos origin = new BlockPos(cx * 16, w.ns.minY(), cz * 16);
      WorldgenRandom random = new WorldgenRandom(new XoroshiroRandomSource(RandomSupport.generateUniqueSeed()));
      long decorationSeed = random.setDecorationSeed(w.seed, origin.getX(), origin.getZ());
      // Биомы области 3x3: перебор всех квартовых ячеек по тем же секциям, что хранит чанк.
      Set<Holder<Biome>> possible = new LinkedHashSet<>();
      int minQy = w.ns.minY() >> 2;
      int cellsY = w.ns.height() >> 2;
      for (int dx = -1; dx <= 1; dx++) {
         for (int dz = -1; dz <= 1; dz++) {
            for (int qx = 0; qx < 4; qx++) {
               for (int qz = 0; qz < 4; qz++) {
                  for (int qy = 0; qy < cellsY; qy++) {
                     possible.add(w.noiseBiome(((cx + dx) * 16 >> 2) + qx, minQy + qy, ((cz + dz) * 16 >> 2) + qz));
                  }
               }
            }
         }
      }
      possible.retainAll(biomes);
      int steps = featureList.size();
      for (int step = 0; step < steps; step++) {
         var possibleThisStep = new java.util.TreeSet<Integer>();
         var stepData = featureList.get(step);
         for (Holder<Biome> biome : possible) {
            var inBiome = biome.value().getGenerationSettings().features();
            if (step < inBiome.size()) {
               inBiome.get(step).stream().map(Holder::value).forEach(f -> possibleThisStep.add(stepData.indexMapping().applyAsInt(f)));
            }
         }
         for (int index : possibleThisStep) {
            PlacedFeature feature = stepData.features().get(index);
            random.setFeatureSeed(decorationSeed, index, step);
            if (skip.contains(ids.get(feature))) continue;
            feature.placeWithBiomeCheck(level, generator, random, origin);
         }
      }
   }

   /**
    * Принудительная посадка каждой поддержанной настроенной фичи (деревья, лозы, глыбы, колодец, бамбук,
    * грибы, снег) в пяти точках чанка подряд одним ГСЧ; свежая область на каждую фичу.
    */
   static void forced(OracleWorld w, int cx, int cz, Map<Long, BlockState[]> base, java.util.function.BiConsumer<String, long[]> emit) {
      var ids = new java.util.TreeMap<String, ConfiguredFeature<?, ?>>();
      w.lookup.lookupOrThrow(net.minecraft.core.registries.Registries.CONFIGURED_FEATURE).listElements().forEach(h -> {
         var f = h.value().feature();
         if (f instanceof net.minecraft.world.level.levelgen.feature.TreeFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.FallenTreeFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.VinesFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.BlockBlobFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.DesertWellFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.BambooFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.HugeRedMushroomFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.HugeBrownMushroomFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.VegetationPatchFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.GeodeFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.FossilFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.TemplateFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.RootSystemFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.SculkPatchFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.CoralFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.SimpleRandomSelectorFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.SequenceFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.WeightedRandomSelectorFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.SpeleothemFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.SpeleothemClusterFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.LargeDripstoneFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.LakeFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.MonsterRoomFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.MultifaceGrowthFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.BlueIceFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.SpikeFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.IcebergFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.UnderwaterMagmaFeature
            || f instanceof net.minecraft.world.level.levelgen.feature.SnowAndFreezeFeature) {
            ids.put(h.key().identifier().toString(), h.value());
         }
      });
      int salt = 0;
      for (var e : ids.entrySet()) {
          var region = new Region(w, cx, cz);
         for (int dx = -1; dx <= 1; dx++) {
            for (int dz = -1; dz <= 1; dz++) {
               region.chunks.put(Region.key(cx + dx, cz + dz), w.restore(cx + dx, cz + dz, base.get(Region.key(cx + dx, cz + dz))));
            }
         }
         Heightmap.primeHeightmaps(region.chunk(cx, cz), java.util.EnumSet.of(Heightmap.Types.MOTION_BLOCKING, Heightmap.Types.MOTION_BLOCKING_NO_LEAVES, Heightmap.Types.OCEAN_FLOOR, Heightmap.Types.WORLD_SURFACE));
         var level = region.level();
         WorldgenRandom random = new WorldgenRandom(new XoroshiroRandomSource(0L));
         long decorationSeed = random.setDecorationSeed(w.seed, cx * 16, cz * 16);
         random.setFeatureSeed(decorationSeed, salt, 0);
         try {
            for (int[] off : new int[][]{{8, 8}, {3, 4}, {13, 5}, {5, 12}, {12, 11}}) {
               int x = cx * 16 + off[0];
               int z = cz * 16 + off[1];
               int y = level.getHeight(Heightmap.Types.OCEAN_FLOOR, x, z);
               e.getValue().place(level, w.generator, random, new BlockPos(x, y, z));
            }
         } catch (UnsupportedOperationException ex) {
            System.err.println("forced: пропуск " + e.getKey() + ": " + ex.getMessage());
            salt++;
            continue; // пока не умеем в оракуле (пустынный мох требует реестров)
         }
         if ((w.seed + ":" + cx + ":" + cz + ":" + e.getKey()).equals(System.getenv("DUMPT"))) {
            var sb = new StringBuilder();
            for (int dz = -1; dz <= 1; dz++) {
               for (int dx = -1; dx <= 1; dx++) {
                  var chunk = region.chunk(cx + dx, cz + dz);
                  var before = base.get(Region.key(cx + dx, cz + dz));
                  for (int yy = 0; yy < w.ns.height(); yy++) {
                     for (int zz = 0; zz < 16; zz++) {
                        for (int xx = 0; xx < 16; xx++) {
                           var pos = new BlockPos((cx + dx) * 16 + xx, w.ns.minY() + yy, (cz + dz) * 16 + zz);
                           var now = chunk.getBlockState(pos);
                           if (now != before[(yy << 8) | (zz << 4) | xx]) sb.append(pos.getX()).append(' ').append(pos.getY()).append(' ').append(pos.getZ()).append(' ').append(fullName(now)).append('\n');
                        }
                     }
                  }
               }
            }
            try { java.nio.file.Files.writeString(Path.of(System.getenv("DUMP_OUT")), sb.toString()); } catch (java.io.IOException ex) { throw new RuntimeException(ex); }
         }
         long[] hashes = new long[9 + 27];
         int n = 0;
         for (int dz = -1; dz <= 1; dz++) {
            for (int dx = -1; dx <= 1; dx++) {
               long sum = 0;
               for (long h : hashSectionsFull(region.chunk(cx + dx, cz + dz), w.ns.minY(), w.ns.height())) sum += h;
               hashes[n++] = sum;
            }
         }
         metaHashes(region, cx, cz, hashes, 9);
         emit.accept("forced " + w.seed + " " + cx + " " + cz + " " + salt + " " + e.getKey(), hashes);
         salt++;
      }
   }

   /**
    * Поставляемый JSON отличается от реестра, собранного из кода: у вишневой кроны кодек пишет в
    * `corner_hole_chance` значение `wide_bottom_layer_hole_chance` (ошибка `forGetter` в Mojang), и настоящий
    * сервер, читающий JSON, видит 0.25 вместо 0.5 из кода. Приводим реестр оракула к поставляемым данным.
    */
   static void matchShippedData(OracleWorld w) {
      w.lookup.lookupOrThrow(net.minecraft.core.registries.Registries.CONFIGURED_FEATURE).listElements().forEach(h -> {
         if (h.value().config() instanceof net.minecraft.world.level.levelgen.feature.configurations.TreeConfiguration cfg
            && cfg.foliagePlacer instanceof net.minecraft.world.level.levelgen.feature.foliageplacers.CherryFoliagePlacer cherry) {
            try {
               var wide = cherry.getClass().getDeclaredField("wideBottomLayerHoleChance");
               var corner = cherry.getClass().getDeclaredField("cornerHoleChance");
               wide.setAccessible(true);
               corner.setAccessible(true);
               corner.setFloat(cherry, wide.getFloat(cherry));
            } catch (ReflectiveOperationException ex) {
               throw new IllegalStateException(ex);
            }
         }
      });
   }

   static void features(Path skipFile, java.util.function.BiConsumer<String, long[]> emit) throws java.io.IOException {
      Set<String> skip = new java.util.HashSet<>(java.nio.file.Files.readAllLines(skipFile));
      skip.remove("");
      if (System.getenv("SKIP_EXTRA") != null) skip.addAll(java.util.List.of(System.getenv("SKIP_EXTRA").split(",")));
      long[] seeds = {0L, 12345L, -987654321L};
      String[][] targets = {
         {"plains", "forest", "desert", "swamp", "taiga", "snowy_plains", "badlands", "river", "ocean", "meadow"},
         {"jungle", "savanna", "birch_forest", "dark_forest", "beach", "deep_ocean", "windswept_hills", "plains", "mangrove_swamp", "cherry_grove"},
         {"flower_forest", "sunflower_plains", "old_growth_pine_taiga", "sparse_jungle", "bamboo_jungle", "frozen_ocean", "mushroom_fields", "lukewarm_ocean", "forest", "desert"},
      };
      for (int si = 0; si < seeds.length; si++) {
         var w = new OracleWorld(seeds[si]);
         matchShippedData(w);
         if (si == 0) LightOracle.synthetic(w, emit);
         var centers = w.pickChunks(targets[si], new int[][]{{0, 0}, {-3, 7}});
         int fell = 0;
         for (long key : centers) {
            int cx = (int)(key >> 32);
            int cz = (int)key;
            Region region = null;
            Map<Long, BlockState[]> base = new HashMap<>();
            {
               // Свежие чанки на каждый набор: декорирование изменяет их.
               region = new Region(w, cx, cz);
               for (int dx = -1; dx <= 1; dx++) {
                  for (int dz = -1; dz <= 1; dz++) {
                     final int gx = cx + dx;
                     final int gz = cz + dz;
                     var snap = base.computeIfAbsent(Region.key(gx, gz), k -> w.generate(gx, gz).afterCarvers());
                     region.chunks.put(Region.key(cx + dx, cz + dz), w.restore(cx + dx, cz + dz, snap));
                  }
               }
               // Центральная карта высот "финальных" типов считается заранее, как в `generateFeatures`.
               Heightmap.primeHeightmaps(region.chunk(cx, cz), java.util.EnumSet.of(Heightmap.Types.MOTION_BLOCKING, Heightmap.Types.MOTION_BLOCKING_NO_LEAVES, Heightmap.Types.OCEAN_FLOOR, Heightmap.Types.WORLD_SURFACE));
               decorate(w, region, skip);
               if ((seeds[si] + ":" + cx + ":" + cz).equals(System.getenv("DUMP"))) {
                  var sb = new StringBuilder();
                  var chunk = region.chunk(cx, cz);
                  var before = base.get(Region.key(cx, cz));
                  var min = w.ns.minY();
                  for (int y = 0; y < w.ns.height(); y++) {
                     for (int z = 0; z < 16; z++) {
                        for (int x = 0; x < 16; x++) {
                           var now = chunk.getBlockState(new BlockPos(cx * 16 + x, min + y, cz * 16 + z));
                           if (now != before[(y << 8) | (z << 4) | x]) sb.append(cx * 16 + x).append(' ').append(min + y).append(' ').append(cz * 16 + z).append(' ').append(fullName(now)).append('\n');
                        }
                     }
                  }
                  java.nio.file.Files.writeString(Path.of(System.getenv("DUMP_OUT")), sb.toString());
               }
               long[] hashes = new long[9 + 24 + 27];
               metaHashes(region, cx, cz, hashes, 9 + 24);
               int n = 0;
               for (int dz = -1; dz <= 1; dz++) {
                  for (int dx = -1; dx <= 1; dx++) {
                     long[] sections = hashSectionsFull(region.chunk(cx + dx, cz + dz), w.ns.minY(), w.ns.height());
                     long sum = 0;
                     for (long h : sections) sum += h;
                     hashes[n++] = sum;
                     if (dx == 0 && dz == 0) System.arraycopy(sections, 0, hashes, 9, 24);
                  }
               }
               emit.accept("features all " + seeds[si] + " " + cx + " " + cz, hashes);
               LightOracle.run(w, region, cx, cz, "light " + seeds[si] + " " + cx + " " + cz, emit);
            }
            if (fell < 4) {
               fell++;
               forced(w, cx, cz, base, emit);
            }
         }
      }
   }
}
