import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Map;
import java.util.Set;
import java.util.function.BiConsumer;
import net.minecraft.core.BlockPos;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.levelgen.Heightmap;

/**
 * Эталон стадий одного измерения (Нижний мир, Энд) настоящим кодом ванили: биомы, шум, поверхность,
 * карверы и декорация по чанкам. Строки: `dim <измерение> <стадия> <сид> <cx> <cz> : хеши по секциям`.
 */
final class DimensionOracle {
   private DimensionOracle() {
   }

   private static final long K = 0x9E3779B97F4A7C15L;

   static long[] hashStates(BlockState[] states, int height) {
      long[] hashes = new long[height / 16];
      for (int i = 0; i < states.length; i++) {
         int y = i >> 8;
         int idx = ((y & 15) << 8) | (i & 255);
         hashes[y >> 4] += FeatureOracle.stateHash(states[i]) * (idx * 2L + 1) * K;
      }
      return hashes;
   }

   static long[] hashBiomes(OracleWorld w, int cx, int cz) {
      int minQ = w.ns.minY() >> 2;
      int cells = w.ns.height() >> 2;
      long[] out = new long[cells >> 2];
      for (int qy = 0; qy < cells; qy++) {
         for (int qz = 0; qz < 4; qz++) {
            for (int qx = 0; qx < 4; qx++) {
               var b = w.noiseBiome(cx * 4 + qx, minQ + qy, cz * 4 + qz);
               long h = b.unwrapKey().orElseThrow().identifier().toString().hashCode();
               int idx = ((qy & 3) << 4) | (qz << 2) | qx;
               out[qy >> 2] += h * (idx * 2L + 1) * K;
            }
         }
      }
      return out;
   }

   /** Шипы Энда для зерна: тот же кэш, что у фичи, но без мира (нужно лишь зерно). */
   @SuppressWarnings("unchecked")
   static java.util.List<net.minecraft.world.level.levelgen.feature.EndSpikeFeature.EndSpike> spikes(long seed) {
      try {
         long key = net.minecraft.util.RandomSource.createThreadLocalInstance(seed).nextLong() & 65535L;
         var field = net.minecraft.world.level.levelgen.feature.EndSpikeFeature.class.getDeclaredField("SPIKE_CACHE");
         field.setAccessible(true);
         var cache = (com.google.common.cache.LoadingCache<Long, java.util.List<net.minecraft.world.level.levelgen.feature.EndSpikeFeature.EndSpike>>)field.get(null);
         return cache.getUnchecked(key);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   static void run(String dim, Path skipFile, BiConsumer<String, long[]> emit) throws java.io.IOException {
      Set<String> skip = new HashSet<>(Files.readAllLines(skipFile));
      skip.remove("");
      long[] seeds = {0L, 12345L, -987654321L};
      String[] targets = switch (dim) {
         case "nether" -> new String[]{"nether_wastes", "soul_sand_valley", "crimson_forest", "warped_forest", "basalt_deltas"};
         case "the_end" -> new String[]{"the_end", "end_highlands", "end_midlands", "small_end_islands", "end_barrens"};
         default -> new String[]{};
      };
      for (long seed : seeds) {
         var w = new OracleWorld(seed, dim);
         var extras = new java.util.ArrayList<int[]>(java.util.List.of(new int[]{0, 0}, new int[]{-3, 7}, new int[]{40, -25}));
         if (dim.equals("the_end")) {
            // Шипы Энда: фича ставит шип только в чанке его центра; площадка появления в чанке (6, 0).
            for (var spike : spikes(seed)) {
               extras.add(new int[]{spike.getCenterX() >> 4, spike.getCenterZ() >> 4});
            }
            extras.add(new int[]{6, 0});
            // Внешние острова: чанки вокруг кольца за 64 чанками от центра.
            for (int i = 0; i < 40; i++) extras.add(new int[]{70 + i * 7 % 50, -60 + i * 13 % 90});
         }
         var centers = w.pickChunks(targets, extras.toArray(new int[0][]));
         Map<Long, OracleWorld.Gen> gens = new HashMap<>();
         for (long key : centers) {
            int cx = (int)(key >> 32);
            int cz = (int)key;
            if (System.getenv("DUMP") != null && !System.getenv("DUMP").equals(seed + ":" + cx + ":" + cz)) continue;
            String tail = dim + " %s " + seed + " " + cx + " " + cz;
            emit.accept("dim " + String.format(tail, "biome"), hashBiomes(w, cx, cz));
            if ((seed + ":" + cx + ":" + cz).equals(System.getenv("DUMP"))) {
               var sb = new StringBuilder();
               int minQ = w.ns.minY() >> 2;
               for (int qy = 0; qy < (w.ns.height() >> 2); qy++) {
                  for (int qz = 0; qz < 4; qz++) {
                     for (int qx = 0; qx < 4; qx++) {
                        sb.append(cx * 4 + qx).append(' ').append(minQ + qy).append(' ').append(cz * 4 + qz).append(' ')
                           .append(w.noiseBiome(cx * 4 + qx, minQ + qy, cz * 4 + qz).unwrapKey().orElseThrow().identifier().getPath()).append('\n');
                     }
                  }
               }
               Files.writeString(Path.of(System.getenv("DUMP_OUT")), sb.toString());
            }
            var gen = w.generate(cx, cz);
            emit.accept("dim " + String.format(tail, "noise"), hashStates(gen.filled().states(), w.ns.height()));
            emit.accept("dim " + String.format(tail, "surface"), hashStates(gen.afterSurface(), w.ns.height()));
            emit.accept("dim " + String.format(tail, "carved"), hashStates(gen.afterCarvers(), w.ns.height()));
            var region = new FeatureOracle.Region(w, cx, cz);
            for (int dx = -1; dx <= 1; dx++) {
               for (int dz = -1; dz <= 1; dz++) {
                  final int gx = cx + dx;
                  final int gz = cz + dz;
                  var snap = gens.computeIfAbsent(FeatureOracle.Region.key(gx, gz), k -> w.generate(gx, gz));
                  region.chunks.put(FeatureOracle.Region.key(gx, gz), w.restore(gx, gz, snap.afterCarvers()));
               }
            }
            Heightmap.primeHeightmaps(region.chunk(cx, cz), java.util.EnumSet.of(Heightmap.Types.MOTION_BLOCKING, Heightmap.Types.MOTION_BLOCKING_NO_LEAVES, Heightmap.Types.OCEAN_FLOOR, Heightmap.Types.WORLD_SURFACE));
            FeatureOracle.decorate(w, region, skip);
            if (System.getenv("DUMP") != null) {
               var sb = new StringBuilder();
               for (int dz = -1; dz <= 1; dz++) {
                  for (int dx = -1; dx <= 1; dx++) {
                     var chunk = region.chunk(cx + dx, cz + dz);
                     var before = gens.get(FeatureOracle.Region.key(cx + dx, cz + dz)).afterCarvers();
                     for (int y = 0; y < w.ns.height(); y++) {
                        for (int z = 0; z < 16; z++) {
                           for (int x = 0; x < 16; x++) {
                              var now = chunk.getBlockState(new BlockPos((cx + dx) * 16 + x, w.ns.minY() + y, (cz + dz) * 16 + z));
                              if (now != before[(y << 8) | (z << 4) | x]) sb.append((cx + dx) * 16 + x).append(' ').append(w.ns.minY() + y).append(' ').append((cz + dz) * 16 + z).append(' ').append(FeatureOracle.fullName(now)).append('\n');
                           }
                        }
                     }
                  }
               }
               Files.writeString(Path.of(System.getenv("DUMP_OUT") + ".blocks"), sb.toString());
            }
            int sections = w.ns.height() / 16;
            long[] hashes = new long[9 + sections];
            int n = 0;
            for (int dz = -1; dz <= 1; dz++) {
               for (int dx = -1; dx <= 1; dx++) {
                  long[] parts = FeatureOracle.hashSectionsFull(region.chunk(cx + dx, cz + dz), w.ns.minY(), w.ns.height());
                  long sum = 0;
                  for (long h : parts) sum += h;
                  hashes[n++] = sum;
                  if (dx == 0 && dz == 0) System.arraycopy(parts, 0, hashes, 9, sections);
               }
            }
            emit.accept("dim " + String.format(tail, "features"), hashes);
            if (gens.size() > 200) gens.clear();
         }
      }
   }
}
