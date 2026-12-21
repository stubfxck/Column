import java.io.IOException;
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
import net.minecraft.world.level.levelgen.placement.PlacedFeature;

/** Настоящая стадия features (`ChunkGenerator.applyBiomeDecoration` без структур) на области 3×3 чанков. */
final class FeatureOracle {
   /** Наборы типов фич, которые уже реализованы в Rust; для каждого набора пишется свой эталон. */
   static final List<List<String>> SETS = List.of(
      List.of("minecraft:ore", "minecraft:scattered_ore")
   );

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
      final WorldgenRandom random;

      Region(OracleWorld w, int centerX, int centerZ) {
         this.w = w;
         this.centerX = centerX;
         this.centerZ = centerZ;
         this.random = new WorldgenRandom(new net.minecraft.world.level.levelgen.LegacyRandomSource(w.seed));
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
               chunk(SectionPos.blockToSectionCoord(p.getX()), SectionPos.blockToSectionCoord(p.getZ())).setBlockState(p, (BlockState)a[1], (Integer)a[2]);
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
               return w.manager;
            case "getBlockEntity":
               return null;
            case "setCurrentlyGenerating":
               return null;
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

   static String typeOf(PlacedFeature pf) {
      return BuiltInRegistries.FEATURE.getKey(pf.feature().value().feature()).toString();
   }

   static boolean allowed(PlacedFeature pf, Set<String> set) {
      return pf.getFeatures().allMatch(h -> set.contains(BuiltInRegistries.FEATURE.getKey(h.value().feature()).toString()));
   }

   /** Декорирует центральный чанк по правилам `applyBiomeDecoration`, пропуская фичи вне набора. */
   static void decorate(OracleWorld w, Region region, Set<String> set) {
      var generator = w.generator;
      var biomes = new LinkedHashSet<Holder<Biome>>();
      for (var pair : w.overworld.values()) biomes.add(w.biomeKeys.getOrThrow(pair.getSecond()));
      List<FeatureSorter.StepFeatureData> featureList = FeatureSorter.buildFeaturesPerStep(List.copyOf(biomes), b -> b.value().getGenerationSettings().features(), true);
      var level = region.level();
      int cx = region.centerX;
      int cz = region.centerZ;
      BlockPos origin = new BlockPos(cx * 16, w.ns.minY(), cz * 16);
      WorldgenRandom random = new WorldgenRandom(new XoroshiroRandomSource(RandomSupport.generateUniqueSeed()));
      long decorationSeed = random.setDecorationSeed(w.seed, origin.getX(), origin.getZ());
      // Биомы области 3×3: перебор всех квартовых ячеек по тем же секциям, что хранит чанк.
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
            if (!allowed(feature, set)) continue;
            feature.placeWithBiomeCheck(level, generator, random, origin);
         }
      }
   }

   static void features(java.util.function.BiConsumer<String, long[]> emit) {
      long[] seeds = {0L, 12345L, -987654321L};
      String[][] targets = {
         {"plains", "forest", "desert", "swamp", "taiga", "snowy_plains", "badlands", "river", "ocean", "meadow"},
         {"jungle", "savanna", "birch_forest", "dark_forest", "beach", "deep_ocean", "windswept_hills", "plains", "mangrove_swamp", "cherry_grove"},
         {"flower_forest", "sunflower_plains", "old_growth_pine_taiga", "sparse_jungle", "bamboo_jungle", "frozen_ocean", "mushroom_fields", "lukewarm_ocean", "forest", "desert"},
      };
      for (int si = 0; si < seeds.length; si++) {
         var w = new OracleWorld(seeds[si]);
         var centers = w.pickChunks(targets[si], new int[][]{{0, 0}, {-3, 7}});
         for (long key : centers) {
            int cx = (int)(key >> 32);
            int cz = (int)key;
            Region region = null;
            Map<Long, BlockState[]> base = new HashMap<>();
            for (var set : SETS) {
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
               // Центральная карта высот «финальных» типов считается заранее, как в `generateFeatures`.
               Heightmap.primeHeightmaps(region.chunk(cx, cz), java.util.EnumSet.of(Heightmap.Types.MOTION_BLOCKING, Heightmap.Types.MOTION_BLOCKING_NO_LEAVES, Heightmap.Types.OCEAN_FLOOR, Heightmap.Types.WORLD_SURFACE));
               decorate(w, region, new LinkedHashSet<>(set));
               long[] hashes = new long[9 + 24];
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
               emit.accept("features " + String.join(",", set) + " " + seeds[si] + " " + cx + " " + cz, hashes);
            }
         }
      }
   }
}
