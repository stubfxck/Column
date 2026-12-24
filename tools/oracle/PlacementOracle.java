import java.util.ArrayList;
import java.util.List;
import java.util.function.BiConsumer;
import net.minecraft.core.BlockPos;
import net.minecraft.core.SectionPos;
import net.minecraft.core.registries.Registries;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.levelgen.Heightmap;
import net.minecraft.world.level.levelgen.RandomSupport;
import net.minecraft.world.level.levelgen.WorldgenRandom;
import net.minecraft.world.level.levelgen.XoroshiroRandomSource;
import net.minecraft.world.level.levelgen.structure.BoundingBox;
import net.minecraft.world.level.levelgen.structure.Structure;
import net.minecraft.world.level.levelgen.structure.StructureStart;

/**
 * Размещение частей структур настоящим кодом: структурная часть `applyBiomeDecoration`
 * (`StructureStart.placeInChunk` в порядке реестра структур), без фич.
 *
 * Окружение: PLACE_RADIUS (радиус поиска стартов, по умолчанию 64), PLACE_IDS (полные id через запятую),
 * PLACE_PER (стартов на структуру, 2), PLACE_CHUNKS (чанков на старт, 4), PLACE_SEEDS (через запятую).
 */
final class PlacementOracle {
   static void run(BiConsumer<String, long[]> emit) throws ReflectiveOperationException {
      OracleWorld.boot();
      OracleWorld.taggedBiomes = true;
      var f = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
      f.setAccessible(true);
      var unsafe = (sun.misc.Unsafe) f.get(null);
      var templates = (net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplateManager) FeatureOracle.structureManager(unsafe);
      int radius = Integer.parseInt(System.getenv().getOrDefault("PLACE_RADIUS", "64"));
      int per = Integer.parseInt(System.getenv().getOrDefault("PLACE_PER", "2"));
      int perStart = Integer.parseInt(System.getenv().getOrDefault("PLACE_CHUNKS", "4"));
      String only = System.getenv("PLACE_IDS");
      var onlyIds = only == null ? null : java.util.List.of(only.split(","));
      var seedList = new ArrayList<Long>();
      for (String s : System.getenv().getOrDefault("PLACE_SEEDS", "0,12345,-987654321").split(",")) seedList.add(Long.parseLong(s));
      emit.accept("radius", new long[]{radius});
      for (long seed : seedList) {
         var s = StructureOracle.setup(seed);
         int sections = StructureOracle.heightAccessor().getHeight() >> 4;
         var factory = net.minecraft.world.level.chunk.PalettedContainerFactory.create(s.reg());
         var height = StructureOracle.heightAccessor();
         var plain = new net.minecraft.world.level.StructureManager(null, new net.minecraft.world.level.levelgen.WorldOptions(seed, true, false), null);
         var all = new ArrayList<StructureStart>();
         for (int cx = -radius; cx <= radius; cx++) {
            for (int cz = -radius; cz <= radius; cz++) {
               boolean any = false;
               for (var set : s.state().possibleStructureSets()) {
                  if (set.value().placement().isStructureChunk(s.state(), cx, cz)) { any = true; break; }
               }
               if (!any) continue;
               var chunk = new net.minecraft.world.level.chunk.ProtoChunk(new ChunkPos(cx, cz), net.minecraft.world.level.chunk.UpgradeData.EMPTY, height, factory, null);
               s.generator().createStructures(s.reg(), s.state(), plain, chunk, templates, StructureOracle.levelKey());
               all.addAll(chunk.getAllStarts().values());
            }
         }
         var listed = new StructureOracle.ListedStructures(all, seed);
         var registry = s.reg().lookupOrThrow(Registries.STRUCTURE);
         var w = new OracleWorld(seed, StructureOracle.DIM);
         w.beardSource = listed;
         // Порядок реестра структур по шагам: от него зависит `index` в `setFeatureSeed`.
         var byStep = new java.util.TreeMap<Integer, List<Structure>>();
         registry.listElements().forEach(h -> byStep.computeIfAbsent(h.value().step().ordinal(), k -> new ArrayList<>()).add(h.value()));
         if (seed == seedList.get(0)) {
            for (var e : byStep.entrySet()) {
               int i = 0;
               for (var structure : e.getValue()) emit.accept("sorder " + e.getKey() + " " + (i++) + " " + registry.getKey(structure), new long[0]);
            }
         }
         var order = new ArrayList<Long>();
         var taken = new java.util.TreeMap<String, Integer>();
         var covered = new java.util.TreeMap<Long, String>();
         for (var start : all) {
            if (!start.isValid()) continue;
            String id = registry.getKey(start.getStructure()).toString();
            if (onlyIds != null && !onlyIds.contains(id)) continue;
            int n = taken.merge(id, 1, Integer::sum);
            if (n > per) continue;
            // Старт должен целиком лежать в области, где известны все соседние старты.
            var bb = start.getBoundingBox();
            if (Math.abs(bb.minX() >> 4) > radius - 10 || Math.abs(bb.maxX() >> 4) > radius - 10 || Math.abs(bb.minZ() >> 4) > radius - 10 || Math.abs(bb.maxZ() >> 4) > radius - 10) continue;
            var chunks = new ArrayList<Long>();
            for (int x = bb.minX() >> 4; x <= bb.maxX() >> 4; x++) {
               for (int z = bb.minZ() >> 4; z <= bb.maxZ() >> 4; z++) {
                  // Часть должна пересекать чанк (иначе `placeInChunk` ничего не сделает).
                  int x0 = x * 16, z0 = z * 16;
                  boolean hit = false;
                  for (var piece : start.getPieces()) if (piece.getBoundingBox().intersects(x0, z0, x0 + 15, z0 + 15)) { hit = true; break; }
                  if (hit && onlyIds != null) {
                     // Чанк не должен задевать структуры вне набора: они еще не портированы.
                     for (var other : listed.startsForStructure(new ChunkPos(x, z), st -> true)) {
                        if (!onlyIds.contains(registry.getKey(other.getStructure()).toString())) { hit = false; break; }
                     }
                  }
                  if (hit) chunks.add(ChunkPos.pack(x, z));
               }
            }
            var centerChunk = start.getChunkPos();
            chunks.sort((a, b) -> {
               var pa = ChunkPos.unpack(a);
               var pb = ChunkPos.unpack(b);
               int da = Math.abs(pa.x() - centerChunk.x()) + Math.abs(pa.z() - centerChunk.z());
               int db = Math.abs(pb.x() - centerChunk.x()) + Math.abs(pb.z() - centerChunk.z());
               return da != db ? Integer.compare(da, db) : Long.compare(a, b);
            });
            for (int i = 0; i < Math.min(perStart, chunks.size()); i++) {
               if (covered.putIfAbsent(chunks.get(i), id) == null) order.add(chunks.get(i));
            }
         }
         String reuse = System.getenv("PLACE_REUSE");
         if (reuse != null) {
            order.clear();
            covered.clear();
            try {
               for (var line : java.nio.file.Files.readAllLines(java.nio.file.Path.of(reuse))) {
                  var parts = line.split(" ");
                  if (!parts[0].equals("place") || Long.parseLong(parts[1]) != seed) continue;
                  long key = ChunkPos.pack(Integer.parseInt(parts[2]), Integer.parseInt(parts[3]));
                  order.add(key);
                  covered.put(key, parts[4]);
               }
            } catch (java.io.IOException e) {
               throw new java.io.UncheckedIOException(e);
            }
         }
         var baseCache = new java.util.HashMap<Long, net.minecraft.world.level.block.state.BlockState[]>();
         for (long key : order) {
            var pos = ChunkPos.unpack(key);
            int cx = pos.x(), cz = pos.z();
            var region = new FeatureOracle.Region(w, cx, cz);
            for (int dx = -1; dx <= 1; dx++) {
               for (int dz = -1; dz <= 1; dz++) {
                  final int gx = cx + dx, gz = cz + dz;
                  var snap = baseCache.computeIfAbsent(ChunkPos.pack(gx, gz), k -> w.generate(gx, gz).stored());
                  region.chunks.put(FeatureOracle.Region.key(gx, gz), w.restore(gx, gz, snap));
               }
            }
            Heightmap.primeHeightmaps(region.chunk(cx, cz), java.util.EnumSet.of(Heightmap.Types.MOTION_BLOCKING, Heightmap.Types.MOTION_BLOCKING_NO_LEAVES, Heightmap.Types.OCEAN_FLOOR, Heightmap.Types.WORLD_SURFACE));
            long[] pre = new long[9];
            {
               int k = 0;
               for (int dz = -1; dz <= 1; dz++) {
                  for (int dx = -1; dx <= 1; dx++) {
                     long sum = 0;
                     for (long h : FeatureOracle.hashSectionsFull(region.chunk(cx + dx, cz + dz), w.ns.minY(), w.ns.height())) sum += h;
                     pre[k++] = sum;
                  }
               }
            }
            net.minecraft.world.level.block.state.BlockState[] before = null;
            if (System.getenv("PLACE_CHG") != null) {
               before = new net.minecraft.world.level.block.state.BlockState[16 * 16 * w.ns.height()];
               var ch0 = region.chunk(cx, cz);
               for (int y = 0; y < w.ns.height(); y++) for (int z = 0; z < 16; z++) for (int x = 0; x < 16; x++)
                  before[(y << 8) | (z << 4) | x] = ch0.getBlockState(new BlockPos(cx * 16 + x, w.ns.minY() + y, cz * 16 + z));
            }
            final var beforeF = before;
            if (System.getenv("PLACE_DUMP") != null) {
               for (var st : all) {
                  var bb = st.getBoundingBox();
                  if (st.isValid() && st.getStructure().terrainAdaptation() != net.minecraft.world.level.levelgen.structure.TerrainAdjustment.NONE && Math.abs(bb.minX() - cx * 16) < 200 && Math.abs(bb.minZ() - cz * 16) < 200) System.err.println("near " + cx + " " + cz + " " + registry.getKey(st.getStructure()) + " " + bb);
               }
               var ch = region.chunk(cx, cz);
               for (int z = 0; z < 16; z++) for (int x = 0; x < 16; x++) {
                  int y = w.ns.minY() + w.ns.height() - 1;
                  while (y > w.ns.minY() && ch.getBlockState(new BlockPos(cx * 16 + x, y, cz * 16 + z)).isAir()) y--;
                  System.err.println("dump " + cx + " " + cz + " " + x + " " + z + " " + y + " " + w.manager.getBiome(new BlockPos(cx * 16 + x, y, cz * 16 + z)).unwrapKey().get().identifier().getPath() + " " + ch.getBlockState(new BlockPos(cx * 16 + x, y, cz * 16 + z)) + " " + ch.getBlockState(new BlockPos(cx * 16 + x, y - 1, cz * 16 + z)));
               }
            }
            var level = region.level();
            var random = new WorldgenRandom(new XoroshiroRandomSource(RandomSupport.generateUniqueSeed()));
            BlockPos origin = new BlockPos(cx * 16, w.ns.minY(), cz * 16);
            long decorationSeed = random.setDecorationSeed(seed, origin.getX(), origin.getZ());
            var sectionPos = SectionPos.of(new ChunkPos(cx, cz), w.ns.minY() >> 4);
            var writable = new BoundingBox(cx * 16, w.ns.minY() + 1, cz * 16, cx * 16 + 15, w.ns.minY() + w.ns.height() - 1, cz * 16 + 15);
            for (var e : byStep.entrySet()) {
               int index = 0;
               for (var structure : e.getValue()) {
                  random.setFeatureSeed(decorationSeed, index, e.getKey());
                  for (var start : listed.startsForStructure(sectionPos, structure)) {
                     start.placeInChunk(level, listed, w.generator, random, writable, new ChunkPos(cx, cz));
                  }
                  index++;
               }
            }
            if (beforeF != null) {
               var ch1 = region.chunk(cx, cz);
               for (int y = 0; y < w.ns.height(); y++) for (int z = 0; z < 16; z++) for (int x = 0; x < 16; x++) {
                  var now = ch1.getBlockState(new BlockPos(cx * 16 + x, w.ns.minY() + y, cz * 16 + z));
                  if (now != beforeF[(y << 8) | (z << 4) | x]) System.err.println("chg " + cx + " " + cz + " " + (cx * 16 + x) + " " + (w.ns.minY() + y) + " " + (cz * 16 + z) + " " + now);
               }
            }
            long[] hashes = new long[9 + sections + 1 + 9 + 27];
            FeatureOracle.metaHashes(region, cx, cz, hashes, 9 + sections + 1 + 9);
            int n = 0;
            for (int dz = -1; dz <= 1; dz++) {
               for (int dx = -1; dx <= 1; dx++) {
                  long[] sectionHashes = FeatureOracle.hashSectionsFull(region.chunk(cx + dx, cz + dz), w.ns.minY(), w.ns.height());
                  long sum = 0;
                  for (long h : sectionHashes) sum += h;
                  hashes[n++] = sum;
                  if (dx == 0 && dz == 0) System.arraycopy(sectionHashes, 0, hashes, 9, sections);
               }
            }
            long beHash = 0;
            for (int dz = -1; dz <= 1; dz++) {
               for (int dx = -1; dx <= 1; dx++) {
                  for (var e : region.chunk(cx + dx, cz + dz).getBlockEntities().entrySet()) {
                     if (e.getValue() instanceof net.minecraft.world.level.block.entity.BrushableBlockEntity bbe) {
                        try {
                           var lt = net.minecraft.world.level.block.entity.BrushableBlockEntity.class.getDeclaredField("lootTable");
                           var ls = net.minecraft.world.level.block.entity.BrushableBlockEntity.class.getDeclaredField("lootTableSeed");
                           lt.setAccessible(true);
                           ls.setAccessible(true);
                           var lootKey = (net.minecraft.resources.ResourceKey<?>) lt.get(bbe);
                           if (lootKey != null) {
                              var bp = e.getKey();
                              long th = lootKey.identifier().toString().hashCode();
                              beHash += ((((long)bp.getX() * 1000003L + bp.getY()) * 1000003L + bp.getZ()) * 1000003L + th) * 1000003L + ls.getLong(bbe);
                           }
                        } catch (ReflectiveOperationException ex) { throw new IllegalStateException(ex); }
                     }
                     if (e.getValue() instanceof net.minecraft.world.RandomizableContainer rc && rc.getLootTable() != null) {
                        var bp = e.getKey();
                        long th = rc.getLootTable().identifier().toString().hashCode();
                        beHash += ((((long)bp.getX() * 1000003L + bp.getY()) * 1000003L + bp.getZ()) * 1000003L + th) * 1000003L + rc.getLootTableSeed();
                     }
                  }
               }
            }
            hashes[9 + sections] = beHash;
            System.arraycopy(pre, 0, hashes, 10 + sections, 9);
            emit.accept("place " + seed + " " + cx + " " + cz + " " + covered.get(key), hashes);
            if (!region.spawned.isEmpty()) emit.accept("ents " + seed + " " + cx + " " + cz + " " + covered.get(key), entities(region.spawned));
         }
      }
   }

   /** По пять чисел на сущность (вид, место, поворот) в порядке самих чисел. */
   static long[] entities(java.util.List<net.minecraft.world.entity.Entity> spawned) {
      var rows = new ArrayList<long[]>();
      for (var e : spawned) {
         // часовому шалкеру города Края поворот не задают: он остается случайным из конструктора
         float yaw = e.getType() == net.minecraft.world.entity.EntityTypes.SHULKER ? 0 : e.getYRot();
         rows.add(new long[]{
            net.minecraft.world.entity.EntityType.getKey(e.getType()).toString().hashCode(),
            Double.doubleToLongBits(e.getX()), Double.doubleToLongBits(e.getY()), Double.doubleToLongBits(e.getZ()),
            Float.floatToIntBits(yaw)});
      }
      rows.sort(java.util.Arrays::compare);
      return rows.stream().flatMapToLong(java.util.Arrays::stream).toArray();
   }
}
