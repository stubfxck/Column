import com.mojang.serialization.Dynamic;
import com.mojang.serialization.Lifecycle;
import java.io.DataInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;
import net.minecraft.core.BlockPos;
import net.minecraft.core.RegistryAccess;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;
import net.minecraft.nbt.NbtOps;
import net.minecraft.resources.RegistryOps;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.LevelHeightAccessor;
import net.minecraft.world.level.LevelSettings;
import net.minecraft.world.level.WorldDataConfiguration;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunkSection;
import net.minecraft.world.level.chunk.PalettedContainerFactory;
import net.minecraft.world.level.chunk.storage.RegionFile;
import net.minecraft.world.level.chunk.storage.RegionStorageInfo;
import net.minecraft.world.level.chunk.storage.SerializableChunkData;
import net.minecraft.world.level.levelgen.Heightmap;
import net.minecraft.world.level.levelgen.WorldGenSettings;
import net.minecraft.world.level.storage.PrimaryLevelData;
import net.minecraft.world.clock.PackedClockStates;

/**
 * Читает мир, записанный Column (`WORLD`), кодом ванили: level.dat, настройки генерации, часы и
 * каждый чанк из region-файлов. Хеши блоков и биомов сверяются со списком `column-check.txt`,
 * который пишет тест `column-storage`.
 */
final class WorldCheck {
   private static final int MIN_Y = -64;
   private static final int SECTIONS = 24;

   /** Записи порталов из файлов POI против списка `column-portals.txt`. */
   private static void checkPortals(Path world, RegistryAccess.Frozen access) throws IOException {
      var ops = RegistryOps.create(NbtOps.INSTANCE, access);
      var info = new RegionStorageInfo("column", Level.OVERWORLD, "poi");
      Path regions = world.resolve("dimensions/minecraft/overworld/poi");
      var found = new java.util.TreeSet<String>();
      try (var files = Files.newDirectoryStream(regions, "r.*.mca")) {
         for (Path file : files) {
            String[] name = file.getFileName().toString().split("\\.");
            int rx = Integer.parseInt(name[1]), rz = Integer.parseInt(name[2]);
            try (var region = new RegionFile(info, file, regions, false)) {
               for (int i = 0; i < 1024; i++) {
                  var pos = new ChunkPos(rx * 32 + (i & 31), rz * 32 + (i >> 5));
                  CompoundTag tag;
                  try (DataInputStream in = region.getChunkDataInputStream(pos)) {
                     if (in == null) continue;
                     tag = NbtIo.read(in);
                  }
                  var sections = tag.getCompoundOrEmpty("Sections");
                  for (String y : sections.keySet()) {
                     var section = net.minecraft.world.entity.ai.village.poi.PoiSection.Packed.CODEC
                        .parse(ops, sections.get(y)).getOrThrow();
                     for (var record : section.records()) {
                        check(record.poiType().is(net.minecraft.world.entity.ai.village.poi.PoiTypes.NETHER_PORTAL),
                           pos + ": не тот тип записи");
                        BlockPos p = record.pos();
                        check(p.getX() >> 4 == pos.x() && p.getZ() >> 4 == pos.z() && p.getY() >> 4 == Integer.parseInt(y),
                           pos + ": запись не в своей секции " + p);
                        found.add(p.getX() + " " + p.getY() + " " + p.getZ());
                     }
                  }
               }
            }
         }
      }
      var listed = new java.util.TreeSet<>(Files.readAllLines(world.resolve("column-portals.txt")));
      check(found.equals(listed), "порталы: " + found + " вместо " + listed);
      System.out.println("порталы в POI: " + found.size());
   }

   /**
    * Записи сущностей из файлов `entities`: поля предметов и динамита разбираются кодеками ванили,
    * как в `Entity.load`, `ItemEntity` и `PrimedTnt`.
    */
   static void entities(Path world) throws IOException {
      RegistryAccess.Frozen access = StructureOracle.registries();
      var ops = RegistryOps.create(NbtOps.INSTANCE, access);
      var info = new RegionStorageInfo("column", Level.OVERWORLD, "entities");
      Path regions = world.resolve("dimensions/minecraft/overworld/entities");
      var found = new java.util.TreeMap<String, Integer>();
      try (var files = Files.newDirectoryStream(regions, "r.*.mca")) {
         for (Path file : files) {
            String[] name = file.getFileName().toString().split("\\.");
            int rx = Integer.parseInt(name[1]), rz = Integer.parseInt(name[2]);
            try (var region = new RegionFile(info, file, regions, false)) {
               for (int i = 0; i < 1024; i++) {
                  var pos = new ChunkPos(rx * 32 + (i & 31), rz * 32 + (i >> 5));
                  CompoundTag tag;
                  try (DataInputStream in = region.getChunkDataInputStream(pos)) {
                     if (in == null) continue;
                     tag = NbtIo.read(in);
                  }
                  int[] at = tag.getIntArray("Position").orElseThrow();
                  check(at[0] == pos.x() && at[1] == pos.z(), pos + ": чужое место чанка");
                  for (var element : tag.getListOrEmpty("Entities")) {
                     var entity = (CompoundTag) element;
                     String id = entity.getStringOr("id", "");
                     net.minecraft.world.entity.EntityType.CODEC.parse(ops, entity.get("id")).getOrThrow();
                     var place = net.minecraft.world.phys.Vec3.CODEC.parse(ops, entity.get("Pos")).getOrThrow();
                     check(((int) Math.floor(place.x)) >> 4 == pos.x() && ((int) Math.floor(place.z)) >> 4 == pos.z(),
                        pos + ": сущность не в своем чанке " + place);
                     net.minecraft.world.phys.Vec3.CODEC.parse(ops, entity.get("Motion")).getOrThrow();
                     net.minecraft.core.UUIDUtil.CODEC.parse(ops, entity.get("UUID")).getOrThrow();
                     if (id.equals("minecraft:item")) {
                        var stack = net.minecraft.world.item.ItemStack.CODEC.parse(ops, entity.get("Item")).getOrThrow();
                        check(entity.getShort("Age").isPresent() && entity.getShort("PickupDelay").isPresent()
                           && entity.getShort("Health").isPresent(), pos + ": поля предмета");
                        id += " " + stack.getItem() + " x" + stack.getCount();
                     } else if (id.equals("minecraft:tnt")) {
                        var state = BlockState.CODEC.parse(ops, entity.get("block_state")).getOrThrow();
                        check(entity.getShort("fuse").isPresent(), pos + ": нет фитиля");
                        id += " " + state.getBlock().getDescriptionId();
                     }
                     found.merge(id, 1, Integer::sum);
                  }
               }
            }
         }
      }
      check(!found.isEmpty(), "нет ни одной сущности");
      System.out.println("сущности на диске разобраны: " + found);
   }

   static void run(Path world) throws IOException {
      RegistryAccess.Frozen access = StructureOracle.registries();
      checkLevel(world, access);
      checkPortals(world, access);
      Map<ChunkPos, String> expected = new HashMap<>();
      for (String line : Files.readAllLines(world.resolve("column-check.txt"))) {
         String[] p = line.split(" ");
         expected.put(new ChunkPos(Integer.parseInt(p[0]), Integer.parseInt(p[1])), p[2] + " " + p[3]);
      }
      var factory = PalettedContainerFactory.create(access);
      var height = LevelHeightAccessor.create(MIN_Y, SECTIONS * 16);
      var info = new RegionStorageInfo("column", Level.OVERWORLD, "chunk");
      Path regions = world.resolve("dimensions/minecraft/overworld/region");
      Map<String, Integer> statuses = new java.util.TreeMap<>();
      int blockEntities = 0;
      int matched = 0;
      try (var files = Files.newDirectoryStream(regions, "r.*.mca")) {
         for (Path file : files) {
            String[] name = file.getFileName().toString().split("\\.");
            int rx = Integer.parseInt(name[1]), rz = Integer.parseInt(name[2]);
            try (var region = new RegionFile(info, file, regions, false)) {
               for (int i = 0; i < 1024; i++) {
                  var pos = new ChunkPos(rx * 32 + (i & 31), rz * 32 + (i >> 5));
                  CompoundTag tag;
                  try (DataInputStream in = region.getChunkDataInputStream(pos)) {
                     if (in == null) continue;
                     tag = NbtIo.read(in);
                  }
                  var chunk = SerializableChunkData.parse(height, factory, tag);
                  check(chunk != null && chunk.chunkPos().equals(pos), pos + ": чанк не разобран");
                  statuses.merge(chunk.chunkStatus().toString(), 1, Integer::sum);
                  var sections = new LevelChunkSection[SECTIONS];
                  for (var s : chunk.sectionData()) {
                     if (s.chunkSection() != null) sections[s.y() - (MIN_Y >> 4)] = s.chunkSection();
                     if (chunk.lightCorrect()) check(s.skyLight() != null && s.blockLight() != null, pos + ": нет света секции " + s.y());
                  }
                  for (var s : sections) check(s != null, pos + ": не все секции");
                  blockEntities += checkBlockEntities(access, pos, chunk, sections);
                  if (chunk.lightCorrect()) checkHeights(pos, chunk, sections);
                  String want = expected.remove(pos);
                  if (want != null) {
                     check(hashes(sections).equals(want), pos + ": блоки или биомы " + hashes(sections) + ", записывали " + want);
                     matched++;
                  }
               }
            }
         }
      }
      check(expected.isEmpty(), "нет чанков " + expected.keySet());
      System.out.println("мир прочитан ванилью: чанки " + statuses + ", блок-сущностей " + blockEntities + ", совпали блоки и биомы " + matched);
   }

   private static void check(boolean ok, String what) {
      if (!ok) throw new IllegalStateException(what);
   }

   private static void checkLevel(Path world, RegistryAccess access) throws IOException {
      CompoundTag data = NbtIo.readCompressed(world.resolve("level.dat"), NbtAccounter.unlimitedHeap()).getCompoundOrEmpty("Data");
      var input = new Dynamic<>(NbtOps.INSTANCE, (net.minecraft.nbt.Tag) data);
      var settings = LevelSettings.parse(input, WorldDataConfiguration.DEFAULT);
      var level = PrimaryLevelData.parse(input, settings, PrimaryLevelData.SpecialWorldProperty.NONE, Lifecycle.stable());
      check(level.getGameTime() == 100, "время " + level.getGameTime());
      var spawn = level.getRespawnData().globalPos();
      check(spawn.pos().equals(new BlockPos(8, 70, 8)) && spawn.dimension() == Level.OVERWORLD, "точка входа " + spawn);

      var ops = RegistryOps.create(NbtOps.INSTANCE, access);
      var saved = WorldGenSettings.CODEC.parse(ops, savedData(world, "world_gen_settings")).getOrThrow();
      check(saved.options().seed() == 12345L, "зерно " + saved.options().seed());
      check(saved.dimensions().dimensions().size() == 3, "измерения " + saved.dimensions().dimensions().keySet());
      var clocks = PackedClockStates.CODEC.parse(ops, savedData(world, "world_clocks")).getOrThrow();
      var ticks = new java.util.TreeMap<String, Long>();
      clocks.clocks().forEach((clock, state) -> ticks.put(clock.getRegisteredName(), state.totalTicks()));
      var expected = java.util.Map.of("minecraft:overworld", 200L, "minecraft:the_end", 7L);
      check(ticks.equals(expected), "часы " + ticks);
   }

   private static CompoundTag savedData(Path world, String name) throws IOException {
      var tag = NbtIo.readCompressed(world.resolve("data/minecraft/" + name + ".dat"), NbtAccounter.unlimitedHeap());
      return tag.getCompoundOrEmpty("data");
   }

   /** Каждый блок с блок-сущностью описан, и ваниль ее загружает. */
   private static int checkBlockEntities(RegistryAccess access, ChunkPos pos, SerializableChunkData chunk, LevelChunkSection[] sections) {
      int blocks = 0;
      for (var section : sections) {
         for (int i = 0; i < 4096; i++) {
            if (section.getBlockState(i & 15, i >> 8, (i >> 4) & 15).hasBlockEntity()) blocks++;
         }
      }
      for (CompoundTag tag : chunk.blockEntities()) {
         BlockPos at = BlockEntity.getPosFromTag(pos, tag);
         int y = at.getY() - MIN_Y;
         BlockState state = sections[y >> 4].getBlockState(at.getX() & 15, y & 15, at.getZ() & 15);
         check(BlockEntity.loadStatic(at, state, tag, access) != null, pos + ": блок-сущность не загрузилась " + tag);
      }
      check(chunk.blockEntities().size() == blocks, pos + ": блок-сущностей " + chunk.blockEntities().size() + ", блоков с ними " + blocks);
      return blocks;
   }

   /** Карты высот готового чанка совпадают с посчитанными по блокам. */
   private static void checkHeights(ChunkPos pos, SerializableChunkData chunk, LevelChunkSection[] sections) {
      for (Heightmap.Types type : Heightmap.Types.values()) {
         long[] saved = chunk.heightmaps().get(type);
         if (!chunk.chunkStatus().heightmapsAfter().contains(type)) continue;
         check(saved != null, pos + ": нет карты " + type);
         var heights = new net.minecraft.util.SimpleBitStorage(9, 256, saved);
         for (int col = 0; col < 256; col++) {
            int top = SECTIONS * 16;
            while (top > 0 && !type.isOpaque().test(sections[(top - 1) >> 4].getBlockState(col & 15, (top - 1) & 15, col >> 4))) top--;
            check(heights.get(col) == top, pos + ": " + type + " столбец " + col + ": " + heights.get(col) + ", по блокам " + top);
         }
      }
   }

   /** FNV-1a номеров состояний (по два байта) и имен биомов, как в тесте. */
   private static String hashes(LevelChunkSection[] sections) {
      long blocks = 0xcbf29ce484222325L, biomes = 0xcbf29ce484222325L;
      for (var section : sections) {
         for (int i = 0; i < 4096; i++) {
            int id = Block.BLOCK_STATE_REGISTRY.getId(section.getBlockState(i & 15, i >> 8, (i >> 4) & 15));
            blocks = (blocks ^ (id & 255)) * 0x100000001b3L;
            blocks = (blocks ^ (id >> 8)) * 0x100000001b3L;
         }
      }
      for (var section : sections) {
         for (int i = 0; i < 64; i++) {
            String name = section.getNoiseBiome(i & 3, i >> 4, (i >> 2) & 3).unwrapKey().orElseThrow().identifier().getPath();
            for (byte b : (name + "\n").getBytes(StandardCharsets.UTF_8)) biomes = (biomes ^ (b & 255)) * 0x100000001b3L;
         }
      }
      return String.format("%016x %016x", blocks, biomes);
   }
}
