import it.unimi.dsi.fastutil.doubles.DoubleArrayList;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;
import net.minecraft.SharedConstants;
import net.minecraft.core.HolderGetter;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.registries.Registries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.util.Mth;
import net.minecraft.world.level.levelgen.DensityFunction;
import net.minecraft.world.level.levelgen.NoiseGeneratorSettings;
import net.minecraft.world.level.levelgen.NoiseRouter;
import net.minecraft.world.level.levelgen.RandomState;
import net.minecraft.util.RandomSource;
import net.minecraft.world.level.levelgen.LegacyRandomSource;
import net.minecraft.world.level.levelgen.PositionalRandomFactory;
import net.minecraft.world.level.levelgen.RandomSupport;
import net.minecraft.world.level.levelgen.WorldgenRandom;
import net.minecraft.world.level.levelgen.XoroshiroRandomSource;
import net.minecraft.world.level.levelgen.synth.ImprovedNoise;
import net.minecraft.world.level.levelgen.synth.NormalNoise;
import net.minecraft.world.level.levelgen.synth.PerlinNoise;

/**
 * Оракул: печатает эталонные значения из настоящего ванильного кода.
 * Формат: строки "тег аргументы : v v v ...", все числа десятичные i64
 * (double и float передаются битами). Использование: Oracle <папка вывода>.
 */
public class Oracle {
   static final long[] SEEDS = {0L, 1L, -1L, 42L, 12345678901234567L, Long.MIN_VALUE, Long.MAX_VALUE, 25214903917L};
   static final int[] BOUNDS = {1, 2, 3, 5, 10, 16, 100, 255, 256, 1000, 65536, 1 << 30, Integer.MAX_VALUE};

   static final StringBuilder OUT = new StringBuilder();

   static void emit(String head, List<Long> values) {
      OUT.append(head).append(" :");
      for (long v : values) {
         OUT.append(' ').append(v);
      }

      OUT.append('\n');
   }

   static long bits(double d) {
      return Double.doubleToRawLongBits(d);
   }

   static long bits(float f) {
      return Float.floatToRawIntBits(f) & 0xFFFFFFFFL;
   }

   static void script(RandomSource r, long seed, List<Long> out) {
      for (int i = 0; i < 8; i++) out.add((long)r.nextInt());
      for (int b : BOUNDS) for (int i = 0; i < 4; i++) out.add((long)r.nextInt(b));
      for (int i = 0; i < 4; i++) out.add(r.nextLong());
      for (int i = 0; i < 8; i++) out.add(r.nextBoolean() ? 1L : 0L);
      for (int i = 0; i < 6; i++) out.add(bits(r.nextFloat()));
      for (int i = 0; i < 6; i++) out.add(bits(r.nextDouble()));
      for (int i = 0; i < 6; i++) out.add(bits(r.nextGaussian()));
      for (int i = 0; i < 3; i++) out.add((long)r.nextIntBetweenInclusive(-5, 17));
      for (int i = 0; i < 3; i++) out.add((long)r.nextInt(3, 9));
      out.add(bits(r.triangle(1.5, 2.5)));
      out.add(bits(r.triangle(1.5F, 2.5F)));
      r.consumeCount(5);
      out.add(r.nextLong());
      RandomSource f = r.fork();
      for (int i = 0; i < 4; i++) out.add(f.nextLong());
      PositionalRandomFactory pf = r.forkPositional();
      out.add(pf.at(1, 2, 3).nextLong());
      out.add(pf.at(-5, 64, 100000).nextLong());
      out.add(pf.at(Integer.MAX_VALUE, Integer.MIN_VALUE, -1).nextLong());
      out.add(pf.fromHashOf("minecraft:test").nextLong());
      out.add(pf.fromHashOf("octave_-7").nextLong());
      out.add(pf.fromHashOf("é漢😀").nextLong());
      out.add(pf.fromSeed(42L).nextLong());
      r.setSeed(seed + 1);
      for (int i = 0; i < 4; i++) out.add(r.nextLong());
   }

   static void randoms() {
      for (long seed : SEEDS) {
         List<Long> v = new ArrayList<>();
         script(new LegacyRandomSource(seed), seed, v);
         emit("legacy " + seed, v);
         v = new ArrayList<>();
         script(new XoroshiroRandomSource(seed), seed, v);
         emit("xoro " + seed, v);
         v = new ArrayList<>();
         script(new WorldgenRandom(new LegacyRandomSource(seed)), seed, v);
         emit("wgl " + seed, v);
         v = new ArrayList<>();
         script(new WorldgenRandom(new XoroshiroRandomSource(seed)), seed, v);
         emit("wgx " + seed, v);
      }

      int[][] chunks = {{0, 0}, {1, -1}, {-17, 23}, {1875, -1234567}, {Integer.MIN_VALUE, Integer.MAX_VALUE}};
      for (long seed : SEEDS) {
         for (int variant = 0; variant < 2; variant++) {
            List<Long> v = new ArrayList<>();
            for (int[] c : chunks) {
               WorldgenRandom w = new WorldgenRandom(variant == 0 ? new LegacyRandomSource(0L) : new XoroshiroRandomSource(0L));
               v.add(w.setDecorationSeed(seed, c[0], c[1]));
               v.add(w.nextLong());
               w.setFeatureSeed(seed, 17, 3);
               v.add(w.nextLong());
               w.setLargeFeatureSeed(seed, c[0], c[1]);
               v.add(w.nextLong());
               w.setLargeFeatureWithSalt(seed, c[0], c[1], 10387312);
               v.add(w.nextLong());
               v.add((long)w.nextInt(1000));
               v.add((long)w.nextInt(16));
               v.add(bits(w.nextDouble()));
               v.add(RandomSupport.seedFromHashOf("x" + c[0]).seedLo());
               v.add(WorldgenRandom.seedSlimeChunk(c[0], c[1], seed, 987234911L).nextLong());
            }

            emit("worldgen" + variant + " " + seed, v);
         }
      }

      List<Long> v = new ArrayList<>();
      int[] coords = {0, 1, -1, 7, -7, 1000, -1000, 3129871, 116129781, Integer.MAX_VALUE, Integer.MIN_VALUE};
      for (int x : coords) for (int y : coords) for (int z : new int[]{0, -3, 99999, Integer.MIN_VALUE}) v.add(Mth.getSeed(x, y, z));
      emit("getseed", v);
      v = new ArrayList<>();
      for (String s : new String[]{"", "a", "minecraft:continentalness", "octave_-9", "é漢😀", "The quick brown fox"}) {
         RandomSupport.Seed128bit h = RandomSupport.seedFromHashOf(s);
         v.add(h.seedLo());
         v.add(h.seedHi());
      }

      for (long seed : SEEDS) {
         RandomSupport.Seed128bit u = RandomSupport.upgradeSeedTo128bit(seed);
         v.add(u.seedLo());
         v.add(u.seedHi());
      }

      emit("hashes", v);
      lnStress();
   }

   /** Значения Math.log (интринсик HotSpot) на 4000 входах из Xoroshiro. */
   static void lnStress() {
      RandomSource r = new XoroshiroRandomSource(777L);
      List<Long> v = new ArrayList<>();
      for (int i = 0; i < 1500; i++) {
         double x = i % 4 == 0 ? r.nextDouble() * 1e-3 : r.nextDouble();
         v.add(x == 0.0 ? 0L : bits(Math.log(x)));
      }

      emit("lnsamples", v);
   }

   static double[][] points() {
      Random gen = new Random(20260621L);
      List<double[]> p = new ArrayList<>();
      p.add(new double[]{0, 0, 0});
      p.add(new double[]{0.5, 0.5, 0.5});
      p.add(new double[]{-0.5, -0.5, -0.5});
      p.add(new double[]{1e6 + 0.3, 64.7, -2e6 - 0.9});
      p.add(new double[]{33554432.0 + 1.5, -33554432.0 * 3 - 0.25, 33554432.0 / 2});
      p.add(new double[]{-2.9999999e7, 319.99, 2.9999999e7});
      for (int i = 0; i < 60; i++) p.add(new double[]{(gen.nextDouble() - 0.5) * 2000, (gen.nextDouble() - 0.5) * 400, (gen.nextDouble() - 0.5) * 2000});
      for (int i = 0; i < 20; i++) p.add(new double[]{(gen.nextDouble() - 0.5) * 6e7, (gen.nextDouble() - 0.5) * 400, (gen.nextDouble() - 0.5) * 6e7});
      return p.toArray(new double[0][]);
   }

   static void noises() {
      double[][] pts = points();
      List<Long> pl = new ArrayList<>();
      for (double[] p : pts) {
         pl.add(bits(p[0]));
         pl.add(bits(p[1]));
         pl.add(bits(p[2]));
      }

      emit("points", pl);
      long[] seeds = {0L, 1L, 42L, -7046029254386353131L, 12345678901234567L};
      for (long seed : seeds) {
         for (int kind = 0; kind < 2; kind++) {
            RandomSource r = kind == 0 ? new XoroshiroRandomSource(seed) : new LegacyRandomSource(seed);
            ImprovedNoise n = new ImprovedNoise(r);
            List<Long> v = new ArrayList<>();
            v.add(bits(n.xo));
            v.add(bits(n.yo));
            v.add(bits(n.zo));
            for (double[] p : pts) v.add(bits(n.noise(p[0], p[1], p[2])));
            for (double[] p : pts) v.add(bits(n.noise(p[0], p[1], p[2], 0.125, 0.05)));
            emit("improved" + kind + " " + seed, v);
         }
      }

      Object[][] params = {
         {-9, new double[]{1, 1, 2, 2, 2, 1, 1, 1, 1}},
         {-9, new double[]{1, 1, 0, 1, 1}},
         {-10, new double[]{1.5, 0, 1, 0, 0, 0}},
         {0, new double[]{1}},
         {-3, new double[]{1, 1}},
         {-7, new double[]{1, 0, 0, 1}},
         {-8, new double[]{0.5, 1.25, 0, 3, 1, 0.75, 0, 0.125}},
      };
      for (long seed : seeds) {
         for (Object[] pr : params) {
            int first = (Integer)pr[0];
            double[] amps = (double[])pr[1];
            StringBuilder head = new StringBuilder(" " + seed + " " + first);
            for (double a : amps) head.append(' ').append(bits(a));
            NormalNoise nn = NormalNoise.create(new XoroshiroRandomSource(seed), first, amps);
            List<Long> v = new ArrayList<>();
            v.add(bits(nn.maxValue()));
            for (double[] p : pts) v.add(bits(nn.getValue(p[0], p[1], p[2])));
            emit("normal" + head, v);
            PerlinNoise pn = PerlinNoise.create(new XoroshiroRandomSource(seed), first, new DoubleArrayList(amps));
            v = new ArrayList<>();
            for (double[] p : pts) v.add(bits(pn.getValue(p[0], p[1], p[2])));
            emit("perlin" + head, v);
         }
      }
   }

   /** Значения корневых density functions роутера Overworld в точках, без интерполяции чанка. */
   static void density() {
      SharedConstants.tryDetectVersion();
      Bootstrap.bootStrap();
      HolderLookup.Provider lookup = VanillaRegistries.createLookup();
      NoiseGeneratorSettings settings = lookup.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(NoiseGeneratorSettings.OVERWORLD).value();
      HolderGetter<NormalNoise.NoiseParameters> noises = lookup.lookupOrThrow(Registries.NOISE);
      Random gen = new Random(99L);
      int[][] pts = new int[120][];
      for (int i = 0; i < pts.length; i++) {
         int range = i < 60 ? 3000 : 60000;
         pts[i] = new int[]{gen.nextInt(range * 2) - range, gen.nextInt(384 + 64) - 64, gen.nextInt(range * 2) - range};
      }

      List<Long> pl = new ArrayList<>();
      for (int[] p : pts) for (int c : p) pl.add((long)c);
      emit("dfpoints", pl);
      for (long seed : new long[]{0L, 12345L, -987654321L}) {
         NoiseRouter r = RandomState.create(settings, noises, seed).router();
         String[] names = {"barrier", "floodedness", "spread", "lava", "temperature", "vegetation", "continents", "erosion", "depth", "ridges", "surface", "final", "vein_toggle", "vein_ridged", "vein_gap"};
         DensityFunction[] fns = {r.barrierNoise(), r.fluidLevelFloodednessNoise(), r.fluidLevelSpreadNoise(), r.lavaNoise(), r.temperature(), r.vegetation(), r.continents(), r.erosion(), r.depth(), r.ridges(), r.preliminarySurfaceLevel(), r.finalDensity(), r.veinToggle(), r.veinRidged(), r.veinGap()};
         for (int f = 0; f < fns.length; f++) {
            List<Long> v = new ArrayList<>();
            v.add(bits(fns[f].minValue()));
            v.add(bits(fns[f].maxValue()));
            for (int[] p : pts) v.add(bits(fns[f].compute(new DensityFunction.SinglePointContext(p[0], p[1], p[2]))));
            emit("density " + seed + " " + names[f], v);
         }
      }
   }

   static void paramLines(String tag, net.minecraft.world.level.biome.Climate.ParameterList<net.minecraft.resources.ResourceKey<net.minecraft.world.level.biome.Biome>> list) {
      long fp = 0;
      int n = 0;
      for (var p : list.values()) {
         var pt = p.getFirst();
         fp = fp * 1000003L + p.getSecond().identifier().getPath().hashCode();
         for (var par : new net.minecraft.world.level.biome.Climate.Parameter[]{pt.temperature(), pt.humidity(), pt.continentalness(), pt.erosion(), pt.depth(), pt.weirdness()}) {
            fp = fp * 1000003L + par.min();
            fp = fp * 1000003L + par.max();
         }
         fp = fp * 1000003L + pt.offset();
         if (++n % 100 == 0 || n == list.values().size()) {
            OUT.append(tag).append(' ').append(n).append(' ').append(fp).append('\n');
         }
      }
   }

   /** Таблицы параметров биомов и результаты поиска (в том числе по настоящему сэмплеру). */
   /** Точки, с которых ваниль начинает искать место появления: `зерно : x z`. */
   static void spawnSearch() {
      SharedConstants.tryDetectVersion();
      Bootstrap.bootStrap();
      HolderLookup.Provider lookup = VanillaRegistries.createLookup();
      NoiseGeneratorSettings settings = lookup.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(NoiseGeneratorSettings.OVERWORLD).value();
      HolderGetter<NormalNoise.NoiseParameters> noises = lookup.lookupOrThrow(Registries.NOISE);
      Random seeds = new Random(7L);
      for (int i = 0; i < 40; i++) {
         long seed = i < 3 ? new long[]{0L, 12345L, -987654321L}[i] : seeds.nextLong();
         var found = RandomState.create(settings, noises, seed).sampler().findSpawnPosition();
         emit("spawn " + seed, List.of((long) found.getX(), (long) found.getZ()));
      }
   }

   static void biomes() {
      SharedConstants.tryDetectVersion();
      Bootstrap.bootStrap();
      var presets = net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList.knownPresets();
      var overworld = presets.get(net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList.Preset.OVERWORLD);
      var nether = presets.get(net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList.Preset.NETHER);
      paramLines("p", overworld);
      paramLines("n", nether);
      Random gen = new Random(5L);
      for (int i = 0; i < 1500; i++) {
         long[] v = new long[6];
         for (int k = 0; k < 6; k++) v[k] = gen.nextInt(24001) - 12000;
         v[4] = gen.nextInt(13001) - 1000;
         var t = new net.minecraft.world.level.biome.Climate.TargetPoint(v[0], v[1], v[2], v[3], v[4], v[5]);
         OUT.append("a");
         for (long x : v) OUT.append(' ').append(x);
         OUT.append(' ').append(overworld.findValue(t).identifier().getPath()).append('\n');
      }
      HolderLookup.Provider lookup = VanillaRegistries.createLookup();
      NoiseGeneratorSettings settings = lookup.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(NoiseGeneratorSettings.OVERWORLD).value();
      HolderGetter<NormalNoise.NoiseParameters> noises = lookup.lookupOrThrow(Registries.NOISE);
      Random pos = new Random(6L);
      for (long seed : new long[]{0L, 12345L, -987654321L}) {
         var sampler = RandomState.create(settings, noises, seed).sampler();
         for (int i = 0; i < 700; i++) {
            int qx = pos.nextInt(10001) - 5000;
            int qy = pos.nextInt(97) - 16;
            int qz = pos.nextInt(10001) - 5000;
            var t = sampler.sample(qx, qy, qz);
            OUT.append("b ").append(seed).append(' ').append(qx).append(' ').append(qy).append(' ').append(qz).append(' ')
               .append(overworld.findValue(t).identifier().getPath()).append('\n');
         }
      }
   }

   /** Подкласс только ради доступа к protected-методу. */
   static class OracleChunk extends net.minecraft.world.level.levelgen.NoiseChunk {
      OracleChunk(int cellCountXZ, RandomState rs, int minX, int minZ,
                  net.minecraft.world.level.levelgen.NoiseSettings ns, NoiseGeneratorSettings settings,
                  net.minecraft.world.level.levelgen.Aquifer.FluidPicker picker,
                  net.minecraft.world.level.levelgen.Beardifier beard) {
         super(cellCountXZ, rs, minX, minZ, ns,
               beard, settings, picker,
               net.minecraft.world.level.levelgen.blending.Blender.empty());
      }

      net.minecraft.world.level.block.state.BlockState state() {
         return getInterpolatedState();
      }
   }

   /** Стадия noise ванильного генератора (как `doFill`): хэши блоков по секциям. */
   static void chunks() {
      SharedConstants.tryDetectVersion();
      Bootstrap.bootStrap();
      HolderLookup.Provider lookup = VanillaRegistries.createLookup();
      NoiseGeneratorSettings settings = lookup.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(NoiseGeneratorSettings.OVERWORLD).value();
      HolderGetter<NormalNoise.NoiseParameters> noises = lookup.lookupOrThrow(Registries.NOISE);
      net.minecraft.world.level.levelgen.NoiseSettings ns = settings.noiseSettings();
      net.minecraft.world.level.block.state.BlockState lava = net.minecraft.world.level.block.Blocks.LAVA.defaultBlockState();
      net.minecraft.world.level.block.state.BlockState air = net.minecraft.world.level.block.Blocks.AIR.defaultBlockState();
      int seaLevel = settings.seaLevel();
      var lavaStatus = new net.minecraft.world.level.levelgen.Aquifer.FluidStatus(-54, lava);
      var seaStatus = new net.minecraft.world.level.levelgen.Aquifer.FluidStatus(seaLevel, settings.defaultFluid());
      net.minecraft.world.level.levelgen.Aquifer.FluidPicker picker = (x, y, z) -> y < Math.min(-54, seaLevel) ? lavaStatus : seaStatus;

      int[][] chunkPos = {{0, 0}, {-1, -1}, {5, -3}, {100, 100}, {-50, 37}, {1000, -1000}, {7, 7}, {-300, 20}};
      for (long seed : new long[]{0L, 12345L, -987654321L}) {
         RandomState rs = RandomState.create(settings, noises, seed);
         for (int[] cp : chunkPos) {
            int minX = cp[0] * 16;
            int minZ = cp[1] * 16;
            var filled = fillChunk(rs, settings, picker, cp[0], cp[1]);
            emit("chunk " + seed + " " + cp[0] + " " + cp[1], hashSections(filled.states(), ns.minY(), ns.height()));

         }
      }
   }

   /** Та же стадия noise для настроек больших биомов и расширенного мира. */
   static void worldTypes() {
      SharedConstants.tryDetectVersion();
      Bootstrap.bootStrap();
      HolderLookup.Provider lookup = VanillaRegistries.createLookup();
      HolderGetter<NormalNoise.NoiseParameters> noises = lookup.lookupOrThrow(Registries.NOISE);
      var lava = net.minecraft.world.level.block.Blocks.LAVA.defaultBlockState();
      var kinds = java.util.List.of(
         java.util.Map.entry("large_biomes", NoiseGeneratorSettings.LARGE_BIOMES),
         java.util.Map.entry("amplified", NoiseGeneratorSettings.AMPLIFIED));
      int[][] chunkPos = {{0, 0}, {-1, -1}, {5, -3}, {100, 100}, {-50, 37}, {1000, -1000}};
      for (var kind : kinds) {
         NoiseGeneratorSettings settings = lookup.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(kind.getValue()).value();
         var ns = settings.noiseSettings();
         int seaLevel = settings.seaLevel();
         var lavaStatus = new net.minecraft.world.level.levelgen.Aquifer.FluidStatus(-54, lava);
         var seaStatus = new net.minecraft.world.level.levelgen.Aquifer.FluidStatus(seaLevel, settings.defaultFluid());
         net.minecraft.world.level.levelgen.Aquifer.FluidPicker picker = (x, y, z) -> y < Math.min(-54, seaLevel) ? lavaStatus : seaStatus;
         for (long seed : new long[]{0L, 12345L}) {
            RandomState rs = RandomState.create(settings, noises, seed);
            for (int[] cp : chunkPos) {
               var filled = fillChunk(rs, settings, picker, cp[0], cp[1]);
               emit(kind.getKey() + " " + seed + " " + cp[0] + " " + cp[1], hashSections(filled.states(), ns.minY(), ns.height()));
            }
         }
      }
   }

   /** `marks`: клетки, которые `doFill` помечает для постобработки, в порядке обхода. */
   record Filled(net.minecraft.world.level.block.state.BlockState[] states, OracleChunk chunk, java.util.List<Integer> marks) {}

   /** Заполняет чанк блоками стадии noise ровно как `doFill`: индекс `((y - minY) << 8) | (z << 4) | x`. */
   static Filled fillChunk(RandomState rs, NoiseGeneratorSettings settings, net.minecraft.world.level.levelgen.Aquifer.FluidPicker picker, int chunkX, int chunkZ) {
      return fillChunk(rs, settings, picker, chunkX, chunkZ, net.minecraft.world.level.levelgen.Beardifier.EMPTY);
   }

   static Filled fillChunk(RandomState rs, NoiseGeneratorSettings settings, net.minecraft.world.level.levelgen.Aquifer.FluidPicker picker, int chunkX, int chunkZ, net.minecraft.world.level.levelgen.Beardifier beard) {
      net.minecraft.world.level.levelgen.NoiseSettings ns = settings.noiseSettings();
      int minX = chunkX * 16;
      int minZ = chunkZ * 16;
      OracleChunk nc = new OracleChunk(16 / ns.getCellWidth(), rs, minX, minZ, ns, settings, picker, beard);
      int cellW = ns.getCellWidth();
      int cellH = ns.getCellHeight();
      int cellMinY = Mth.floorDiv(ns.minY(), cellH);
      int cellCountY = Mth.floorDiv(ns.height(), cellH);
      var states = new net.minecraft.world.level.block.state.BlockState[ns.height() * 256];
      var air = net.minecraft.world.level.block.Blocks.AIR.defaultBlockState();
      java.util.Arrays.fill(states, air);
      var marks = new ArrayList<Integer>();
      nc.initializeForFirstCellX();
      for (int cellX = 0; cellX < 16 / cellW; cellX++) {
         nc.advanceCellX(cellX);
         for (int cellZ = 0; cellZ < 16 / cellW; cellZ++) {
            for (int cellY = cellCountY - 1; cellY >= 0; cellY--) {
               nc.selectCellYZ(cellY, cellZ);
               for (int yInCell = cellH - 1; yInCell >= 0; yInCell--) {
                  int posY = (cellMinY + cellY) * cellH + yInCell;
                  nc.updateForY(posY, (double)yInCell / cellH);
                  for (int xInCell = 0; xInCell < cellW; xInCell++) {
                     int posX = minX + cellX * cellW + xInCell;
                     nc.updateForX(posX, (double)xInCell / cellW);
                     for (int zInCell = 0; zInCell < cellW; zInCell++) {
                        int posZ = minZ + cellZ * cellW + zInCell;
                        nc.updateForZ(posZ, (double)zInCell / cellW);
                        var state = nc.state();
                        if (state == null) state = settings.defaultBlock();
                        int index = ((posY - ns.minY()) << 8) | ((posZ & 15) << 4) | (posX & 15);
                        states[index] = state;
                        if (nc.aquifer().shouldScheduleFluidUpdate() && !state.getFluidState().isEmpty()) marks.add(index);
                     }
                  }
               }
            }
         }
         nc.swapSlices();
      }
      nc.stopInterpolation();
      return new Filled(states, nc, marks);
   }

   /** Хеш по 16-блочным секциям: сумма `hash(имя) * (индекс * 2 + 1) * K`. */
   static List<Long> hashSections(net.minecraft.world.level.block.state.BlockState[] states, int minY, int height) {
      long[] hashes = new long[height / 16];
      for (int i = 0; i < states.length; i++) {
         int y = i >> 8;
         int idx = ((y & 15) << 8) | (i & 255);
         String name = net.minecraft.core.registries.BuiltInRegistries.BLOCK.getKey(states[i].getBlock()).toString();
         hashes[y >> 4] += (long)name.hashCode() * (idx * 2L + 1) * 0x9E3779B97F4A7C15L;
      }
      List<Long> out = new ArrayList<>();
      for (long h : hashes) out.add(h);
      return out;
   }

   /** Номера и записи всех состояний блоков: хеш в порядке глобальных идентификаторов. */
   static void blockStates() throws IOException {
      SharedConstants.tryDetectVersion();
      Bootstrap.bootStrap();
      long h = 0;
      int n = 0;
      for (var state : net.minecraft.world.level.block.Block.BLOCK_STATE_REGISTRY) {
         int id = net.minecraft.world.level.block.Block.BLOCK_STATE_REGISTRY.getId(state);
         StringBuilder sb = new StringBuilder(net.minecraft.core.registries.BuiltInRegistries.BLOCK.getKey(state.getBlock()).toString());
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
         h += (long)sb.toString().hashCode() * (id * 2L + 1);
         n++;
      }
      OUT.setLength(0);
      OUT.append("states ").append(n).append(' ').append(h).append('\n');
   }

   /** Хеш таблицы `Mth.sin` (биты float по индексам). */
   static long sinTableHash() {
      long h = 0;
      for (int i = 0; i < 65536; i++) {
         h += (long)Float.floatToRawIntBits(Mth.sin((i + 0.5) / 10430.378350470453)) * (i * 2L + 1);
      }
      return h;
   }

   /** Поверхность настоящим `SurfaceSystem` на настоящем `ProtoChunk`. */
   static void surface() {
      for (long seed : new long[]{0L, 12345L, -987654321L}) {
         var w = new OracleWorld(seed);
         var sampler = w.sampler;
         var overworld = w.overworld;

         // Подбор чанков: по одному на каждый целевой биом, плюс несколько произвольных.
         String[] targets = {"eroded_badlands", "badlands", "wooded_badlands", "frozen_ocean", "deep_frozen_ocean", "ice_spikes", "mushroom_fields",
            "swamp", "mangrove_swamp", "desert", "snowy_plains", "frozen_peaks", "jagged_peaks", "stony_peaks", "windswept_gravelly_hills",
            "snowy_beach", "beach", "old_growth_pine_taiga", "stony_shore", "snowy_slopes", "grove", "meadow", "cherry_grove", "warm_ocean", "windswept_savanna", "savanna", "plains", "river", "frozen_river"};
         java.util.LinkedHashSet<Long> picked = new java.util.LinkedHashSet<>();
         java.util.Map<String, long[]> found = new java.util.LinkedHashMap<>();
         for (int step = 0; step < 6000 && found.size() < targets.length; step++) {
            // Спираль квадратов по сетке 96 блоков вокруг начала координат.
            long sx = ((step * 7919L) % 257) - 128;
            long sz = ((step * 104729L) % 263) - 131;
            for (int qy : new int[]{16, 36}) {
               String b = overworld.findValue(sampler.sample((int)(sx * 24), qy, (int)(sz * 24))).identifier().getPath();
               for (String t : targets) {
                  if (t.equals(b) && !found.containsKey(t)) {
                     found.put(t, new long[]{(sx * 96) >> 4, (sz * 96) >> 4});
                  }
               }
            }
         }
         System.err.println("surface seed " + seed + ": найдено " + found.keySet());
         for (var e : found.entrySet()) picked.add(((long)(int)e.getValue()[0] << 32) | ((long)(int)e.getValue()[1] & 0xFFFFFFFFL));
         for (int[] extra : new int[][]{{0, 0}, {-1, -1}, {5, -3}, {100, 100}, {-50, 37}}) picked.add(((long)extra[0] << 32) | ((long)extra[1] & 0xFFFFFFFFL));

         for (long key : picked) {
            int cx = (int)(key >> 32);
            int cz = (int)key;
            var gen = w.generate(cx, cz);
            emit("surface " + seed + " " + cx + " " + cz, hashSections(gen.afterSurface(), w.ns.minY(), w.ns.height()));
            emit("carved " + seed + " " + cx + " " + cz, hashSections(gen.afterCarvers(), w.ns.minY(), w.ns.height()));
         }
      }
   }

   /** Быстрый путь для разработки фич: только флаги блоков и эталон features.txt (`ORACLE_ONLY=features`). */
   static void featuresOnly(Path dir) throws IOException {
      FeatureOracle.features(dir.resolve("features.skip"), (head, values) -> {
         List<Long> list = new ArrayList<>();
         for (long v : values) list.add(v);
         emit(head, list);
      });
      Files.writeString(dir.resolve("features.txt"), OUT.toString());
   }

   /** Только эталон структур (`ORACLE_ONLY=structures`). */
   static void structuresOnly(Path dir) throws IOException {
      // structures.txt только по верхнему миру: другие измерения дают лишь старты
      boolean skipPlacement = System.getenv("STRUCT_ONLY") != null || System.getenv("STRUCT_DIM") != null;
      if (!skipPlacement) {
         StructureOracle.placements((head, values) -> {
            List<Long> list = new ArrayList<>();
            for (long v : values) list.add(v);
            emit(head, list);
         });
      }
      if (!skipPlacement) {
         Files.writeString(dir.resolve("structures.txt"), OUT.toString());
         OUT.setLength(0);
      }
      try {
         StructureOracle.starts((head, values) -> {
            List<Long> list = new ArrayList<>();
            for (long v : values) list.add(v);
            emit(head, list);
         });
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
      Files.writeString(dir.resolve(System.getenv().getOrDefault("STRUCT_FILE", "structure_starts.txt")), OUT.toString());
   }

   public static void main(String[] args) throws IOException {
      Path dir = Path.of(args[0]);
      Files.createDirectories(dir);
      if ("structures".equals(System.getenv("ORACLE_ONLY"))) {
         structuresOnly(dir);
         return;
      }
      if ("placement".equals(System.getenv("ORACLE_ONLY"))) {
         try {
            PlacementOracle.run((head, values) -> {
               List<Long> list = new ArrayList<>();
               for (long v : values) list.add(v);
               emit(head, list);
            });
         } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
         }
         Files.writeString(dir.resolve(System.getenv().getOrDefault("PLACE_FILE", "placement.txt")), OUT.toString());
         return;
      }
      if ("worldtypes".equals(System.getenv("ORACLE_ONLY"))) {
         worldTypes();
         Files.writeString(dir.resolve("worldtypes.txt"), OUT.toString());
         return;
      }
      if ("beard".equals(System.getenv("ORACLE_ONLY"))) {
         try {
            StructureOracle.beard((head, values) -> {
               List<Long> list = new ArrayList<>();
               for (long v : values) list.add(v);
               emit(head, list);
            });
         } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
         }
         Files.writeString(dir.resolve("beard.txt"), OUT.toString());
         return;
      }
      if ("packets".equals(System.getenv("ORACLE_ONLY"))) {
         PacketCheck.run(Path.of(System.getenv("PACKETS")));
         return;
      }
      if ("serverbound".equals(System.getenv("ORACLE_ONLY"))) {
         ServerboundDump.run(dir.resolve("../../../column-protocol/tests/golden/serverbound.txt").normalize());
         return;
      }
      if ("clicks".equals(System.getenv("ORACLE_ONLY"))) {
         int cases = Integer.parseInt(System.getenv().getOrDefault("CASES", "20000"));
         Path golden = dir.resolve("../../../column-server/tests/golden/clicks.txt").normalize();
         Path clicks = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         ClickOracle.run(clicks, cases, false);
         ClickOracle.run(clicks.resolveSibling("block_ticks.txt"), cases, true);
         ClickOracle.runFluid(clicks.resolveSibling("fluid_ticks.txt"), cases);
         ClickOracle.runPost(clicks.resolveSibling("post_process.txt"), cases);
         ClickOracle.runBucket(clicks.resolveSibling("bucket.txt"), cases);
         ClickOracle.runBoneMeal(clicks.resolveSibling("bone_meal.txt"), cases);
         ClickOracle.runFalling(clicks.resolveSibling("falling.txt"), cases);
         ClickOracle.runFire(clicks.resolveSibling("fire.txt"), cases);
         ClickOracle.runWeather(clicks.resolveSibling("weather.txt"), cases);
         ClickOracle.runPortal(clicks.resolveSibling("portal.txt"), cases / 5, cases / 50);
         int random = Integer.parseInt(System.getenv().getOrDefault("RANDOM_CASES", String.valueOf(cases / 2)));
         ClickOracle.runRandom(clicks.resolveSibling("random_ticks.txt"), random);
         int trees = Integer.parseInt(System.getenv().getOrDefault("TREE_CASES", String.valueOf(cases / 50)));
         GrowOracle.run(clicks.resolveSibling("grow_trees.txt"), trees);
         return;
      }
      if ("redstone".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/redstone.txt").normalize();
         Path out = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         try {
            RedstoneOracle.run(out, Integer.parseInt(System.getenv().getOrDefault("CASES", "600")));
         } catch (java.io.IOException e) {
            throw new IllegalStateException(e);
         }
         return;
      }
      if ("hopper".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/hopper.txt").normalize();
         Path out = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         try {
            HopperOracle.run(out, Integer.parseInt(System.getenv().getOrDefault("CASES", "600")));
         } catch (java.io.IOException e) {
            throw new IllegalStateException(e);
         }
         return;
      }
      if ("explosion".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/explosion.txt").normalize();
         Path out = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         try {
            ExplosionOracle.run(out, Integer.parseInt(System.getenv().getOrDefault("CASES", "400")));
         } catch (java.io.IOException e) {
            throw new IllegalStateException(e);
         }
         return;
      }
      if ("portal".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/portal.txt").normalize();
         Path out = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         ClickOracle.runPortal(out, 4000, 400);
         return;
      }
      if ("end_portal".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/end_portal.txt").normalize();
         Path out = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         ClickOracle.runEndPortal(out, Integer.parseInt(System.getenv().getOrDefault("CASES", "2000")));
         return;
      }
      if ("loot".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/loot.txt").normalize();
         Path out = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         try {
            LootOracle.run(out, Integer.parseInt(System.getenv().getOrDefault("CASES", "40")));
         } catch (Exception e) {
            throw new IllegalStateException(e);
         }
         return;
      }
      if ("trades".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/trades.txt").normalize();
         Path out = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         try {
            TradeOracle.run(out, Integer.parseInt(System.getenv().getOrDefault("CASES", "40")));
         } catch (Exception e) {
            throw new IllegalStateException(e);
         }
         return;
      }
      if ("enchanting".equals(System.getenv("ORACLE_ONLY"))) {
         EnchantTableOracle.run(dir.resolve("../../../column-server/tests/golden/enchant_table.txt").normalize(),
               Integer.parseInt(System.getenv().getOrDefault("CASES", "3000")));
         return;
      }
      if ("menus".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/menus.txt").normalize();
         Path out = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         MenuOracle.run(out, Integer.parseInt(System.getenv().getOrDefault("CASES", "3000")));
         return;
      }
      if ("crafting".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden").normalize();
         CraftOracle.run(golden.resolve("crafting.txt"), golden.resolve("craft_menus.txt"),
               Integer.parseInt(System.getenv().getOrDefault("CASES", "1500")));
         return;
      }
      if ("stations".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden").normalize();
         StationOracle.run(golden, Integer.parseInt(System.getenv().getOrDefault("CASES", "1500")));
         BrewingOracle.run(golden.resolve("brewing_ticks.txt"), golden.resolve("brewing_menus.txt"),
               Integer.parseInt(System.getenv().getOrDefault("CASES", "1500")));
         return;
      }
      if ("effects".equals(System.getenv("ORACLE_ONLY"))) {
         EffectOracle.run(dir.resolve("../../../column-server/tests/golden/effects.txt").normalize(),
               Integer.parseInt(System.getenv().getOrDefault("CASES", "4000")));
         return;
      }
      if ("contents".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/contents.txt").normalize();
         ContentsOracle.run(golden, Integer.parseInt(System.getenv().getOrDefault("CASES", "300")));
         return;
      }
      if ("carts".equals(System.getenv("ORACLE_ONLY"))) {
         CartOracle.run(dir.resolve("../../../column-server/tests/golden/carts.txt").normalize(),
               Integer.parseInt(System.getenv().getOrDefault("CASES", "300")));
         return;
      }
      if ("stand_up".equals(System.getenv("ORACLE_ONLY"))) {
         StandOracle.run(dir.resolve("../../../column-server/tests/golden/stand_up.txt").normalize(),
               Integer.parseInt(System.getenv().getOrDefault("CASES", "20000")));
         return;
      }
      if ("tools".equals(System.getenv("ORACLE_ONLY"))) {
         ToolOracle.run(dir.resolve("../../../column-server/tests/golden/tool_uses.txt").normalize());
         return;
      }
      if ("furnace".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden").normalize();
         FurnaceOracle.run(golden.resolve("furnace_ticks.txt"), golden.resolve("furnace_menus.txt"),
               Integer.parseInt(System.getenv().getOrDefault("CASES", "1500")));
         FurnaceOracle.campfire(golden.resolve("campfire_ticks.txt"), 600);
         BlockFlagsDump.fuel(Path.of(args[1], "fuel.txt"));
         return;
      }
      if ("commands".equals(System.getenv("ORACLE_ONLY"))) {
         Path golden = dir.resolve("../../../column-server/tests/golden/commands.txt").normalize();
         Path out = System.getenv("OUT") == null ? golden : Path.of(System.getenv("OUT"));
         CommandOracle.run(out, Integer.parseInt(System.getenv().getOrDefault("CASES", "6000")));
         return;
      }
      if ("mobs".equals(System.getenv("ORACLE_ONLY"))) {
         net.minecraft.SharedConstants.tryDetectVersion();
         net.minecraft.server.Bootstrap.bootStrap();
         EntityOracle.dump(Path.of(args[1], "entities.txt"));
         return;
      }
      if ("spawn".equals(System.getenv("ORACLE_ONLY"))) {
         spawnSearch();
         Files.writeString(dir.resolve("spawn.txt"), OUT.toString());
         return;
      }
      if ("world".equals(System.getenv("ORACLE_ONLY"))) {
         WorldCheck.run(Path.of(System.getenv("WORLD")));
         return;
      }
      if ("entities".equals(System.getenv("ORACLE_ONLY"))) {
         WorldCheck.entities(Path.of(System.getenv("WORLD")));
         return;
      }
      if ("player".equals(System.getenv("ORACLE_ONLY"))) {
         PlayerCheck.run(Path.of(System.getenv("PLAYER")));
         return;
      }
      if ("maps".equals(System.getenv("ORACLE_ONLY"))) {
         BlockFlagsDump.mapColors(Path.of(args[1], "map_colors.txt"));
         return;
      }
      if ("flags".equals(System.getenv("ORACLE_ONLY"))) {
         BlockFlagsDump.dump(Path.of(args[1], "block_flags.txt"));
         return;
      }
      if ("dimension".equals(System.getenv("ORACLE_ONLY"))) {
         String dim = System.getenv("DIM");
         if (args.length > 1) BlockFlagsDump.dump(Path.of(args[1], "block_flags.txt"));
         DimensionOracle.run(dim, dir.resolve(dim + ".skip"), (head, values) -> {
            List<Long> list = new ArrayList<>();
            for (long v : values) list.add(v);
            emit(head, list);
         });
         if (System.getenv("DUMP") == null) Files.writeString(dir.resolve("dim_" + dim + ".txt"), OUT.toString());
         return;
      }
      if ("features".equals(System.getenv("ORACLE_ONLY"))) {
         if (args.length > 1) BlockFlagsDump.dump(Path.of(args[1], "block_flags.txt"));
         featuresOnly(dir);
         return;
      }
      randoms();
      Files.writeString(dir.resolve("random.txt"), OUT.toString());
      OUT.setLength(0);
      noises();
      Files.writeString(dir.resolve("noise.txt"), OUT.toString());
      OUT.setLength(0);
      density();
      Files.writeString(dir.resolve("density.txt"), OUT.toString());
      OUT.setLength(0);
      chunks();
      Files.writeString(dir.resolve("chunks.txt"), OUT.toString());
      OUT.setLength(0);
      biomes();
      Files.writeString(dir.resolve("biomes.txt"), OUT.toString());
      OUT.setLength(0);
      surface();
      Files.writeString(dir.resolve("surface.txt"), OUT.toString());
      OUT.setLength(0);
      spawnSearch();
      Files.writeString(dir.resolve("spawn.txt"), OUT.toString());
      OUT.setLength(0);
      OUT.append("sin ").append(sinTableHash()).append('\n');
      Files.writeString(dir.resolve("sin.txt"), OUT.toString());
      blockStates();
      Files.writeString(dir.resolve("states.txt"), OUT.toString());
      OUT.setLength(0);
      if (args.length > 1) BlockFlagsDump.dump(Path.of(args[1], "block_flags.txt"));
      if (args.length > 1) BlockFlagsDump.mapColors(Path.of(args[1], "map_colors.txt"));
      FeatureOracle.features(dir.resolve("features.skip"), (head, values) -> {
         List<Long> list = new ArrayList<>();
         for (long v : values) list.add(v);
         emit(head, list);
      });
      Files.writeString(dir.resolve("features.txt"), OUT.toString());
   }
}
