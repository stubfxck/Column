import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.util.RandomSource;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.Property;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.ticks.LevelChunkTicks;
import net.minecraft.world.ticks.LevelTicks;
import net.minecraft.world.ticks.ScheduledTick;

/**
 * Случайные схемы редстоуна на каменном полу: блоки ставятся и убираются, по ним щелкают и идут
 * игровые тики. Строка случая `c номер`, затем по строке на действие: `o действие | изменившиеся
 * клетки | ждущие тики`. Действия: `s x y z флаги состояние` (`setBlock`), `u x y z` (щелчок),
 * `i x y z ячейка число предмет` (вещи в контейнере), `t x y z` (один игровой тик).
 */
final class RedstoneOracle {
   private static final int Y = 64;
   private static final int REACH = 3;
   private static final int ACTIONS = 40;

   /** Что ставится; повтор в списке повышает частоту. */
   private static final String[] PARTS = {
      "redstone_wire", "redstone_wire", "redstone_wire", "redstone_wire", "redstone_wire", "redstone_wire",
      "redstone_wire", "redstone_wire", "redstone_torch", "redstone_torch", "redstone_wall_torch", "repeater",
      "repeater", "repeater", "comparator", "comparator", "lever", "lever", "stone_button", "oak_button",
      "redstone_block", "stone", "stone", "stone", "glass", "redstone_lamp", "redstone_lamp", "observer",
      "copper_bulb", "waxed_copper_bulb", "iron_door", "oak_door", "oak_trapdoor", "iron_trapdoor",
      "oak_fence_gate", "note_block", "hopper", "dropper", "dispenser",
      "target", "player_head", "oak_shelf", "composter", "cake", "cauldron", "water_cauldron",
      "end_portal_frame", "bell", "smooth_stone_slab", "barrel", "barrel", "chest", "chest",
      "rail", "rail", "rail", "rail", "rail", "rail", "powered_rail", "powered_rail", "powered_rail",
      "activator_rail", "detector_rail",
      "crafter", "crafter", "big_dripleaf", "big_dripleaf",
      "piston", "piston", "piston", "piston", "sticky_piston", "sticky_piston", "sticky_piston",
      "slime_block", "slime_block", "honey_block", "obsidian", "white_glazed_terracotta",
   };

   /** Палитра `PALETTE=pistons`: что толкать, чем липнуть и что ломается, для проверки толкания. */
   private static final String[] PUSHED = {
      "piston", "piston", "piston", "piston", "sticky_piston", "sticky_piston", "sticky_piston", "sticky_piston",
      "slime_block", "slime_block", "slime_block", "slime_block", "honey_block", "honey_block", "honey_block",
      "stone", "stone", "glass", "obsidian", "white_glazed_terracotta", "redstone_block", "redstone_block",
      "redstone_block", "lever", "lever", "lever", "redstone_torch", "observer", "observer", "observer",
      "redstone_wire", "repeater", "stone_button", "rail", "iron_door", "barrel", "note_block",
   };

   /** Чем наполняют контейнеры: стопки по 64, 16 и 1. */
   private static final String[] STUFF = {"stone", "egg", "diamond_sword"};

   /** Свойства, которые у ставящегося блока берутся по умолчанию: их задают сигналы и соседи. */
   private static final java.util.Set<String> CALM = java.util.Set.of(
      "power", "powered", "lit", "open", "locked", "triggered", "waterlogged", "enabled", "has_book",
      "in_wall", "side_chain", "snowy", "extended");

   static void run(Path file, int cases) throws IOException {
      OracleWorld.boot();
      ClickOracle.noDrops();
      ClickOracle.MockLevel level = ClickOracle.allocate(ClickOracle.MockLevel.class);
      ClickOracle.defaults(level);
      // едущим блокам нужны реестры
      level.registries = StructureOracle.registries();
      ClickOracle.MockPlayer player = ClickOracle.allocate(ClickOracle.MockPlayer.class);
      var abilities = new net.minecraft.world.entity.player.Abilities();
      abilities.mayBuild = true;
      abilities.instabuild = true;
      ClickOracle.setFinal(net.minecraft.world.entity.player.Player.class, player, "abilities", abilities);
      ClickOracle.setField(player, "level", level);
      List<Block> parts = new ArrayList<>();
      boolean pushing = "pistons".equals(System.getenv("PALETTE"));
      for (String name : pushing ? PUSHED : PARTS) parts.add(ClickOracle.block(name));
      StringBuilder out = new StringBuilder();
      Map<String, Integer> errors = new TreeMap<>();
      // другие номера случаев для дополнительных проверок
      int first = Integer.parseInt(System.getenv().getOrDefault("FIRST", "0"));
      for (int n = first; n < first + cases; n++) {
         ClickOracle.SplitMix random = new ClickOracle.SplitMix(n);
         level.blocks = new HashMap<>();
         for (int x = -REACH - 1; x <= REACH + 1; x++) {
            for (int z = -REACH - 1; z <= REACH + 1; z++) {
               level.blocks.put(new BlockPos(x, Y - 1, z), Blocks.STONE.defaultBlockState());
            }
         }
         level.queues = ClickOracle.setTicks(level, "blockTicks");
         level.fluidQueues = ClickOracle.setTicks(level, "fluidTicks");
         level.mockRandom = RandomSource.create(n);
         level.entities = new HashMap<>();
         level.now = 0;
         level.events = new java.util.LinkedHashSet<>();
         level.movers = new ArrayList<>();
         level.heard = new ArrayList<>();
         StringBuilder story = new StringBuilder("c ").append(n).append('\n');
         Map<BlockPos, BlockState> seen = new HashMap<>(level.blocks);
         try {
            for (int i = 0; i < ACTIONS; i++) {
               act(story, level, player, parts, random, seen);
            }
            for (int i = 0; i < 12; i++) {
               tick(story, level, seen);
            }
         } catch (RuntimeException e) {
            ClickOracle.fail(errors, e);
            continue;
         }
         out.append(story);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      level.entities = null;
      level.events = null;
      level.heard = null;
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   private static void act(StringBuilder out, ClickOracle.MockLevel level, ClickOracle.MockPlayer player,
         List<Block> parts, ClickOracle.SplitMix random, Map<BlockPos, BlockState> seen) {
      int roll = random.below(108);
      if (roll >= 100) {
         fill(out, level, random, seen);
      } else if (roll < 55) {
         place(out, level, parts, random, seen);
      } else if (roll < 63) {
         List<BlockPos> built = occupied(level, state -> true);
         if (built.isEmpty()) return;
         set(out, level, built.get(random.below(built.size())), Blocks.AIR.defaultBlockState(), 3, seen);
      } else if (roll < 80) {
         List<BlockPos> clickable = occupied(level, state -> state.is(Blocks.LEVER) || state.is(Blocks.STONE_BUTTON)
               || state.is(Blocks.OAK_BUTTON) || state.is(Blocks.REPEATER) || state.is(Blocks.COMPARATOR)
               || state.is(Blocks.REDSTONE_WIRE) || state.is(Blocks.NOTE_BLOCK) || state.is(Blocks.OAK_DOOR)
               || state.is(Blocks.OAK_TRAPDOOR) || state.is(Blocks.OAK_FENCE_GATE));
         if (clickable.isEmpty()) return;
         use(out, level, player, clickable.get(random.below(clickable.size())), seen);
      } else {
         int count = 1 + random.below(4);
         for (int i = 0; i < count; i++) tick(out, level, seen);
      }
   }

   /**
    * Кладет стопку в случайную ячейку одного из контейнеров, как игрок через окно. Раздатчики и
    * выбрасыватели остаются пустыми: вещи из них сервер пока не выдает.
    */
   private static void fill(StringBuilder out, ClickOracle.MockLevel level, ClickOracle.SplitMix random,
         Map<BlockPos, BlockState> seen) {
      List<BlockPos> boxes = occupied(level,
            state -> state.is(Blocks.BARREL) || state.is(Blocks.CHEST) || state.is(Blocks.HOPPER));
      if (boxes.isEmpty()) return;
      BlockPos pos = boxes.get(random.below(boxes.size()));
      var box = (net.minecraft.world.Container) level.getBlockEntity(pos);
      int slot = random.below(box.getContainerSize());
      String name = STUFF[random.below(STUFF.length)];
      var item = BuiltInRegistries.ITEM.getValue(net.minecraft.resources.Identifier.withDefaultNamespace(name));
      var stack = new net.minecraft.world.item.ItemStack(item, 1);
      stack.setCount(1 + random.below(stack.getMaxStackSize()));
      int count = stack.getCount();
      box.setItem(slot, stack);
      box.setChanged();
      out.append("o i");
      at(out, pos);
      out.append(' ').append(slot).append(' ').append(count).append(" minecraft:").append(name);
      result(out, level, seen);
   }

   /** Клетки над полом с блоком, подходящим под `wanted`, в постоянном порядке. */
   private static List<BlockPos> occupied(ClickOracle.MockLevel level,
         java.util.function.Predicate<BlockState> wanted) {
      List<BlockPos> found = new ArrayList<>();
      for (int y = Y; y <= Y + 2; y++) {
         for (int z = -REACH; z <= REACH; z++) {
            for (int x = -REACH; x <= REACH; x++) {
               BlockPos pos = new BlockPos(x, y, z);
               BlockState state = level.getBlockState(pos);
               if (!state.isAir() && wanted.test(state)) found.add(pos);
            }
         }
      }
      return found;
   }

   private static void place(StringBuilder out, ClickOracle.MockLevel level, List<Block> parts,
         ClickOracle.SplitMix random, Map<BlockPos, BlockState> seen) {
      int x = random.below(2 * REACH + 1) - REACH;
      int z = random.below(2 * REACH + 1) - REACH;
      int y = random.below(5) == 0 ? Y + 1 : Y;
      BlockPos pos = new BlockPos(x, y, z);
      if (!level.getBlockState(pos).isAir()) return;
      Block block = parts.get(random.below(parts.size()));
      var states = block.getStateDefinition().getPossibleStates();
      BlockState state = states.get(random.below(states.size()));
      for (Property<?> property : state.getProperties()) {
         if (CALM.contains(property.getName())) state = calm(state, block.defaultBlockState(), property);
      }
      if (block == Blocks.REDSTONE_WIRE) {
         state = block.defaultBlockState();
         for (var side : List.of("north", "east", "south", "west")) state = with(state, side, "side");
         state = state.updateShape(level, level, pos, Direction.UP, pos.above(),
               level.getBlockState(pos.above()), level.getRandom());
      }
      if (block instanceof net.minecraft.world.level.block.DoorBlock) {
         if (!level.getBlockState(pos.above()).isAir()) return;
         BlockState lower = with(state, "half", "lower");
         if (!lower.canSurvive(level, pos)) return;
         set(out, level, pos, lower, 18, seen);
         set(out, level, pos.above(), with(state, "half", "upper"), 3, seen);
         return;
      }
      if (!state.canSurvive(level, pos)) return;
      set(out, level, pos, state, 3, seen);
   }

   private static <T extends Comparable<T>> BlockState calm(BlockState state, BlockState from, Property<T> property) {
      return state.setValue(property, from.getValue(property));
   }

   private static BlockState with(BlockState state, String name, String value) {
      for (Property<?> property : state.getProperties()) {
         if (property.getName().equals(name)) return parsed(state, property, value);
      }
      return state;
   }

   private static <T extends Comparable<T>> BlockState parsed(BlockState state, Property<T> property, String value) {
      return state.setValue(property, property.getValue(value).orElseThrow());
   }

   private static void set(StringBuilder out, ClickOracle.MockLevel level, BlockPos pos, BlockState state,
         int flags, Map<BlockPos, BlockState> seen) {
      level.setBlock(pos, state, flags);
      out.append("o s");
      at(out, pos);
      out.append(' ').append(flags).append(' ').append(Block.getId(state));
      result(out, level, seen);
   }

   private static void use(StringBuilder out, ClickOracle.MockLevel level, ClickOracle.MockPlayer player,
         BlockPos pos, Map<BlockPos, BlockState> seen) {
      level.getBlockState(pos).useWithoutItem(level, player,
            new BlockHitResult(Vec3.atCenterOf(pos), Direction.UP, pos, false));
      out.append("o u");
      at(out, pos);
      result(out, level, seen);
   }

   private static void tick(StringBuilder out, ClickOracle.MockLevel level, Map<BlockPos, BlockState> seen) {
      level.now++;
      level.handling = true;
      LevelTicks<Block> ticks = (LevelTicks<Block>) level.getBlockTicks();
      ticks.tick(level.now, 65536, (pos, block) -> {
         BlockState state = level.getBlockState(pos);
         if (state.is(block)) state.tick(level, pos, level.getRandom());
      });
      level.finishTick();
      out.append("o t 0 0 0");
      result(out, level, seen);
   }

   private static void at(StringBuilder out, BlockPos pos) {
      out.append(' ').append(pos.getX()).append(' ').append(pos.getY()).append(' ').append(pos.getZ());
   }

   private static void result(StringBuilder out, ClickOracle.MockLevel level, Map<BlockPos, BlockState> seen) {
      out.append(" |");
      for (var p : BlockPos.betweenClosed(-REACH - 2, Y - 2, -REACH - 2, REACH + 2, Y + 4, REACH + 2)) {
         BlockState now = level.getBlockState(p);
         BlockState before = seen.getOrDefault(p, Blocks.AIR.defaultBlockState());
         if (now == before) continue;
         seen.put(p.immutable(), now);
         at(out, p);
         out.append(' ').append(Block.getId(now));
      }
      out.append(" |");
      level.queues.stream()
            .flatMap(LevelChunkTicks::getAll)
            .sorted(java.util.Comparator.comparingLong((ScheduledTick<Block> t) -> t.subTickOrder()))
            .forEach(t -> {
               at(out, t.pos());
               out.append(' ').append(BuiltInRegistries.BLOCK.getKey(t.type())).append(' ')
                     .append(t.triggerTick() - level.now).append(' ').append(t.priority().getValue());
            });
      out.append(" |");
      for (String sound : level.heard) out.append(' ').append(sound);
      level.heard.clear();
      out.append('\n');
   }
}
