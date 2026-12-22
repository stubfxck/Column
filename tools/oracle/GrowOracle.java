import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;
import java.util.TreeMap;

import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ChunkMap;
import net.minecraft.server.level.ServerChunkCache;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.SaplingBlock;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;
import net.minecraft.world.level.chunk.status.WorldGenContext;
import net.minecraft.world.level.levelgen.WorldgenRandom;
import net.minecraft.world.level.levelgen.XoroshiroRandomSource;

/**
 * Рост деревьев из саженцев: настоящий {@code SaplingBlock.advanceTree} на подменном мире. Строка
 * `случай земля x y z зерно | клетки поверх земли и воздуха | изменения | тики`. Земля это три слоя
 * одного состояния под саженцем в квадрате 17x17.
 */
final class GrowOracle {
   static final String[] SAPLINGS = {"oak_sapling", "spruce_sapling", "birch_sapling", "jungle_sapling", "acacia_sapling",
      "cherry_sapling", "dark_oak_sapling", "pale_oak_sapling", "mangrove_propagule"};
   static final String[] GROUNDS = {"dirt", "podzol", "coarse_dirt", "moss_block", "mud", "rooted_dirt", "pale_moss_block",
      "muddy_mangrove_roots", "sand", "stone"};
   static final String[] OBSTACLES = {"stone", "oak_log", "oak_leaves", "vine", "glass", "short_grass", "oak_fence", "water",
      "moss_carpet", "cobblestone_slab", "snow", "brown_mushroom", "tall_grass"};
   static final String[] FLOWERS = {"poppy", "dandelion", "torchflower", "flowering_azalea_leaves"};
   static final int HALF = 8;

   static void run(Path file, int cases) throws IOException {
      OracleWorld.boot();
      ClickOracle.MockLevel level = ClickOracle.allocate(ClickOracle.MockLevel.class);
      level.growing = true;
      ClickOracle.defaults(level);
      level.registries = StructureOracle.registries();
      ChunkMap chunkMap = ClickOracle.allocate(ChunkMap.class);
      ClickOracle.setFinal(ChunkMap.class, chunkMap, "worldGenContext", new WorldGenContext(null, null, null, null, null, null));
      ServerChunkCache chunks = ClickOracle.allocate(ServerChunkCache.class);
      ClickOracle.setFinal(ServerChunkCache.class, chunks, "chunkMap", chunkMap);
      ClickOracle.setFinal(ServerLevel.class, level, "chunkSource", chunks);

      StringBuilder out = new StringBuilder();
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         ClickOracle.SplitMix random = new ClickOracle.SplitMix(n);
         Block sapling = ClickOracle.block(SAPLINGS[n % SAPLINGS.length]);
         boolean mangrove = sapling == Blocks.MANGROVE_PROPAGULE;
         String soil = random.below(4) == 0 ? GROUNDS[random.below(GROUNDS.length)] : mangrove ? "mud" : "grass_block";
         BlockState ground = ClickOracle.block(soil).defaultBlockState();
         BlockPos at = new BlockPos(random.below(3) - 1, ClickOracle.Y, random.below(3) - 1);
         Map<BlockPos, BlockState> extra = new HashMap<>();
         surroundings(random, extra, sapling, at);

         level.blocks = new HashMap<>();
         for (int x = -HALF; x <= HALF; x++) {
            for (int z = -HALF; z <= HALF; z++) {
               for (int y = ClickOracle.Y - 3; y < ClickOracle.Y; y++) level.blocks.put(new BlockPos(x, y, z), ground);
            }
         }
         level.blocks.putAll(extra);
         level.queues = ClickOracle.setTicks(level, "blockTicks");
         level.fluidQueues = ClickOracle.setTicks(level, "fluidTicks");
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
         long seed = n * 7919L + 13;
         WorldgenRandom growth = new WorldgenRandom(new XoroshiroRandomSource(seed));
         level.mockRandom = growth;
         try {
            BlockState state = level.getBlockState(at);
            ((SaplingBlock) state.getBlock()).advanceTree(level, at, state, growth);
         } catch (RuntimeException e) {
            ClickOracle.fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(Block.BLOCK_STATE_REGISTRY.getId(ground)).append(' ').append(at.getX())
            .append(' ').append(at.getY()).append(' ').append(at.getZ()).append(' ').append(seed).append(" |");
         ClickOracle.changes(out, extra, Map.of());
         out.append(" |");
         ClickOracle.changes(out, level.blocks, before);
         ClickOracle.ticks(out, level);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Саженец на стадии 1, иногда квадрат из них, цветы, помехи и вода у мангров. */
   static void surroundings(ClickOracle.SplitMix random, Map<BlockPos, BlockState> extra, Block sapling, BlockPos at) {
      if (sapling == Blocks.MANGROVE_PROPAGULE && random.below(2) == 0) {
         int depth = 1 + random.below(3);
         for (int x = -4; x <= 4; x++) {
            for (int z = -4; z <= 4; z++) {
               for (int y = 0; y < depth; y++) extra.put(new BlockPos(x, ClickOracle.Y + y, z), Blocks.WATER.defaultBlockState());
            }
         }
      }
      for (int i = random.below(3) == 0 ? 1 + random.below(8) : 0; i > 0; i--) {
         BlockPos p = at.offset(random.below(9) - 4, random.below(14), random.below(9) - 4);
         extra.put(p, ClickOracle.any(random, ClickOracle.block(OBSTACLES[random.below(OBSTACLES.length)])));
      }
      if (random.below(10) == 0) {
         int height = 3 + random.below(12);
         for (int x = -HALF; x <= HALF; x++) {
            for (int z = -HALF; z <= HALF; z++) extra.put(at.offset(x, height, z), Blocks.STONE.defaultBlockState());
         }
      }
      if (random.below(3) == 0) {
         for (int i = 1 + random.below(3); i > 0; i--) {
            BlockPos p = at.offset(random.below(5) - 2, random.below(3) - 1, random.below(5) - 2);
            extra.put(p, ClickOracle.block(FLOWERS[random.below(FLOWERS.length)]).defaultBlockState());
         }
      }
      String name = sapling.getDescriptionId();
      boolean square = name.contains("dark_oak") || name.contains("pale_oak") ? random.below(8) != 0 : random.below(3) == 0;
      if (square) {
         BlockPos corner = at.offset(-random.below(2), 0, -random.below(2));
         for (BlockPos p : new BlockPos[] {corner, corner.east(), corner.south(), corner.south().east()}) {
            // иногда квадрат неполный
            if (random.below(12) != 0) extra.put(p.immutable(), stage(random, sapling, random.below(2)));
         }
      }
      extra.put(at, stage(random, sapling, 1));
   }

   static BlockState stage(ClickOracle.SplitMix random, Block sapling, int stage) {
      BlockState state = sapling.defaultBlockState().setValue(SaplingBlock.STAGE, stage);
      if (sapling == Blocks.MANGROVE_PROPAGULE) {
         state = state.setValue(BlockStateProperties.AGE_4, random.below(5));
      }
      return state;
   }
}
