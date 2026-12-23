import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.Holder;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.RandomSource;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.item.ItemEntity;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.context.UseOnContext;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;

/**
 * Инструменты по блокам кодом ванили (`tool_uses.txt`): каждое состояние каждым инструментом. Строка
 * это отрезок подряд идущих состояний с одним исходом: инструмент, первое состояние, их число, на
 * сколько сдвигается номер, работает ли под блоком и по нижней грани, звук, событие мира и выпавшее.
 */
final class ToolOracle {
   private static final BlockPos AT = new BlockPos(0, 64, 0);
   private static final String[] TOOLS = {"iron_shovel", "iron_hoe", "iron_axe", "honeycomb"};

   /** Мир из одного блока, запоминающий, что прозвучало и выпало. */
   static final class ToolLevel extends ClickOracle.MockLevel {
      String sound;
      int event;
      String drop;
      /** Что велено поставить: последствия установки это уже не дело инструмента. */
      BlockState placed;

      @Override
      public boolean setBlock(BlockPos pos, BlockState state, int flags, int limit) {
         if (placed == null && pos.equals(AT)) placed = state;
         return super.setBlock(pos, state, flags, limit);
      }

      @Override
      public void playSound(Entity except, BlockPos pos, SoundEvent played, SoundSource source, float volume, float pitch) {
         sound = played.location().getPath();
      }

      @Override
      public void levelEvent(Entity source, int type, BlockPos pos, int data) {
         event = type;
      }

      @Override
      public boolean addFreshEntity(Entity entity) {
         if (entity instanceof ItemEntity item) drop = BuiltInRegistries.ITEM.getKey(item.getItem().getItem()).getPath();
         return true;
      }
   }

   private record Outcome(int delta, boolean covered, boolean below, String sound, int event, String drop) {
   }

   static void run(Path file) throws IOException {
      CraftOracle.boot();
      ToolLevel level = level();
      int lines = 0;
      try (var w = new PrintWriter(Files.newBufferedWriter(file, StandardCharsets.UTF_8))) {
         for (int tool = 0; tool < TOOLS.length; tool++) {
            var item = new ItemStack(CraftOracle.named(TOOLS[tool]));
            int first = -1;
            int count = 0;
            Outcome run = null;
            for (int state = 0; state < Block.BLOCK_STATE_REGISTRY.size(); state++) {
               Outcome got = outcome(level, item, Block.stateById(state));
               if (run != null && run.equals(got)) {
                  count++;
                  continue;
               }
               if (run != null) lines += write(w, tool, first, count, run);
               run = got;
               first = state;
               count = 1;
            }
            if (run != null) lines += write(w, tool, first, count, run);
         }
      }
      System.out.println("отрезков инструментов: " + lines);
   }

   private static int write(PrintWriter w, int tool, int first, int count, Outcome got) {
      w.println(TOOLS[tool] + " " + first + " " + count + " " + got.delta() + " " + (got.covered() ? 1 : 0) + " "
            + (got.below() ? 1 : 0) + " " + got.sound() + " " + got.event() + " " + got.drop());
      return 1;
   }

   /** Что инструмент делает с блоком; `null`, если ничего. */
   private static Outcome outcome(ToolLevel level, ItemStack item, BlockState state) {
      int after = use(level, item, state, Blocks.AIR.defaultBlockState(), Direction.UP);
      if (after == Block.getId(state)) return null;
      String sound = level.sound == null ? "-" : level.sound;
      int event = level.event;
      String drop = level.drop == null ? "-" : level.drop;
      int covered = use(level, item, state, Blocks.STONE.defaultBlockState(), Direction.UP);
      int below = use(level, item, state, Blocks.AIR.defaultBlockState(), Direction.DOWN);
      for (int other : new int[] {covered, below}) {
         if (other != after && other != Block.getId(state)) throw new IllegalStateException("другой исход: " + state);
      }
      return new Outcome(after - Block.getId(state), covered == after, below == after, sound, event, drop);
   }

   private static int use(ToolLevel level, ItemStack item, BlockState state, BlockState above, Direction face) {
      level.blocks = new HashMap<>(Map.of(AT, state, AT.above(), above));
      level.sound = null;
      level.event = 0;
      level.drop = null;
      level.placed = null;
      var hit = new BlockHitResult(Vec3.atCenterOf(AT), face, AT, false);
      var stack = item.copy();
      var context = new UseOnContext(level, null, InteractionHand.OFF_HAND, stack, hit) {
      };
      stack.getItem().useOn(context);
      return Block.getId(level.placed == null ? state : level.placed);
   }

   private static ToolLevel level() {
      try {
         var field = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
         field.setAccessible(true);
         var unsafe = (sun.misc.Unsafe) field.get(null);
         var made = (ToolLevel) unsafe.allocateInstance(ToolLevel.class);
         made.blocks = new HashMap<>();
         made.mockRandom = RandomSource.create(1);
         ClickOracle.defaults(made);
         made.queues = ClickOracle.setTicks(made, "blockTicks");
         made.fluidQueues = ClickOracle.setTicks(made, "fluidTicks");
         return made;
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }
}
