import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;

import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.util.RandomSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.item.PrimedTnt;
import net.minecraft.world.level.Explosion;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.ServerExplosion;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;

/** Взрывы: что разрушено, какой динамит взведен, какие тики поставлены и сколько взято случайных чисел. */
final class ExplosionOracle {

   private static final int Y = 64;
   private static final int REACH = 4;

   private static final String[] PARTS = {
      "stone", "stone", "dirt", "dirt", "oak_planks", "glass", "obsidian", "tnt", "tnt", "white_wool", "cobweb",
      "water", "lava", "sand", "torch", "redstone_wire", "oak_fence", "netherrack", "soul_sand", "bedrock",
      "end_stone", "iron_bars", "short_grass", "oak_leaves", "slime_block", "ladder", "snow", "oak_slab",
   };

   static void run(Path file, int cases) throws IOException {
      OracleWorld.boot();
      ClickOracle.noDrops();
      ClickOracle.MockLevel level = ClickOracle.allocate(ClickOracle.MockLevel.class);
      ClickOracle.defaults(level);
      level.registries = StructureOracle.registries();
      ClickOracle.setFinal(Level.class, level, "damageSources",
            new net.minecraft.world.damagesource.DamageSources(StructureOracle.registries()));
      List<Block> parts = new ArrayList<>();
      for (String name : PARTS) parts.add(ClickOracle.block(name));
      StringBuilder out = new StringBuilder();
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         ClickOracle.SplitMix random = new ClickOracle.SplitMix(n);
         level.blocks = new HashMap<>();
         level.queues = ClickOracle.setTicks(level, "blockTicks");
         level.fluidQueues = ClickOracle.setTicks(level, "fluidTicks");
         level.mockRandom = RandomSource.create(n);
         ClickOracle.setFinal(Level.class, level, "random", level.mockRandom);
         level.added = new ArrayList<>();
         int density = 3 + random.below(7);
         for (int y = Y - 2; y <= Y + 2; y++) {
            for (int z = -REACH; z <= REACH; z++) {
               for (int x = -REACH; x <= REACH; x++) {
                  if (random.below(10) >= density) continue;
                  BlockState state = parts.get(random.below(parts.size())).defaultBlockState();
                  if (state.hasProperty(BlockStateProperties.WATERLOGGED) && random.below(5) == 0) {
                     state = state.setValue(BlockStateProperties.WATERLOGGED, true);
                  }
                  level.blocks.put(new BlockPos(x, y, z), state);
               }
            }
         }
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
         Vec3 center = new Vec3(random.below(400) / 100.0 - 2.0, Y - 1 + random.below(300) / 100.0,
               random.below(400) / 100.0 - 2.0);
         float radius = 1.0F + random.below(11) * 0.5F;
         boolean fire = random.below(4) == 0;
         try {
            new ServerExplosion(level, null, null, null, center, radius, fire, Explosion.BlockInteraction.DESTROY)
                  .explode();
         } catch (RuntimeException e) {
            ClickOracle.fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(center.x).append(' ').append(center.y).append(' ').append(center.z)
               .append(' ').append(radius).append(' ').append(fire ? 1 : 0).append(" |");
         ClickOracle.changes(out, before, new HashMap<>());
         out.append(" |");
         ClickOracle.changes(out, level.blocks, before);
         out.append(" |");
         ClickOracle.queued(out, level.queues, type -> BuiltInRegistries.BLOCK.getKey(type).toString());
         ClickOracle.queued(out, level.fluidQueues, type -> "~" + BuiltInRegistries.FLUID.getKey(type));
         out.append(" |");
         for (Entity entity : level.added) {
            PrimedTnt tnt = (PrimedTnt) entity;
            Vec3 at = tnt.position();
            Vec3 speed = tnt.getDeltaMovement();
            out.append(' ').append(at.x).append(' ').append(at.y).append(' ').append(at.z)
                  .append(' ').append(speed.x).append(' ').append(speed.y).append(' ').append(speed.z)
                  .append(' ').append(tnt.getFuse());
         }
         out.append(" | ").append(level.mockRandom.nextInt(1000000)).append(" |");
         // сколько каждой из трех коробок видно из центра в мире после взрыва
         ClickOracle.SplitMix probe = new ClickOracle.SplitMix(cases + n);
         for (int k = 0; k < 3; k++) {
            double x = probe.below(800) / 100.0 - 4.0;
            double y = Y - 2 + probe.below(500) / 100.0;
            double z = probe.below(800) / 100.0 - 4.0;
            double width = k == 0 ? 0.6F : 0.98F;
            double height = k == 0 ? 1.8F : 0.98F;
            PrimedTnt body = new PrimedTnt(EntityTypes.TNT, level);
            body.setBoundingBox(new AABB(x - width / 2, y, z - width / 2, x + width / 2, y + height, z + width / 2));
            out.append(' ').append(x).append(' ').append(y).append(' ').append(z).append(' ').append(width)
                  .append(' ').append(height).append(' ').append(ServerExplosion.getSeenPercent(center, body));
         }
         out.append('\n');
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      level.added = null;
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }
}
