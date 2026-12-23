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
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.crafting.AbstractCookingRecipe;
import net.minecraft.world.item.crafting.Recipe;
import net.minecraft.world.item.crafting.RecipeHolder;
import net.minecraft.world.level.block.entity.FuelValues;
import net.minecraft.world.Container;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.ChestBlock;
import net.minecraft.world.level.block.HopperBlock;
import net.minecraft.world.level.block.entity.HopperBlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.ChestType;

/**
 * Эталон воронок: несколько ящиков вокруг одной-двух воронок, настоящий {@code pushItemsTick} и
 * слоты всех ящиков после каждого тика, в котором они менялись.
 *
 * <p>Строка: {@code n блоки | тики}. Блок: {@code x,y,z,состояние,пауза,слоты}; тик:
 * {@code номер:x,y,z,слоты}. Слоты: {@code слот*предмет*число+...} или {@code -}.
 */
final class HopperOracle {
   private static final int Y = 64;
   private static final int TICKS = 48;

   /** Стопки по 64, 16 и 1, топливо и ведра для печи, шалкер для запрета. */
   private static Item[] stuff() {
      // предметы существуют только после запуска реестров
      return new Item[] {
      Items.STONE, Items.STONE, Items.COBBLESTONE, Items.ENDER_PEARL, Items.IRON_SWORD, Items.COAL,
      Items.BUCKET, Items.WATER_BUCKET, Items.OAK_LOG, Items.SHULKER_BOX,
      // особым ящикам: зелья, топливо и ингредиенты варки, книги, пластинки, компост
      Items.POTION, Items.SPLASH_POTION, Items.GLASS_BOTTLE, Items.BLAZE_POWDER, Items.NETHER_WART,
      Items.BOOK, Items.ENCHANTED_BOOK, Items.MUSIC_DISC_13, Items.MUSIC_DISC_CAT, Items.WHEAT_SEEDS,
      Items.APPLE, Items.PUMPKIN_PIE, Items.BONE_MEAL,
      };
   }

   static void run(Path file, int cases) throws IOException {
      CraftOracle.boot();
      ClickOracle.noDrops();
      // печи в цепочке спрашивают рецепты и топливо
      var cooking = new ArrayList<RecipeHolder<?>>();
      for (var entry : CraftOracle.parsed().entrySet()) {
         if (entry.getValue() instanceof AbstractCookingRecipe recipe) {
            var key = ResourceKey.create(Registries.RECIPE, entry.getKey());
            cooking.add(new RecipeHolder<Recipe<?>>(key, recipe));
         }
      }
      CraftOracle.CraftLevel level = CraftOracle.world(cooking);
      level.recipes.finalizeRecipeLoading(FeatureFlags.DEFAULT_FLAGS);
      level.fuel = FuelValues.vanillaBurnTimes(CraftOracle.registries, FeatureFlags.DEFAULT_FLAGS);
      ClickOracle.defaults(level);
      level.registries = CraftOracle.registries;
      StringBuilder out = new StringBuilder();
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         ClickOracle.SplitMix random = new ClickOracle.SplitMix(n);
         level.blocks = new HashMap<>();
         level.queues = ClickOracle.setTicks(level, "blockTicks");
         level.fluidQueues = ClickOracle.setTicks(level, "fluidTicks");
         level.mockRandom = net.minecraft.util.RandomSource.create(n);
         level.entities = new HashMap<>();
         level.now = 0;
         StringBuilder story = new StringBuilder().append(n);
         try {
            build(level, random);
            simulate(story, level);
         } catch (RuntimeException e) {
            ClickOracle.fail(errors, e);
            continue;
         }
         out.append(story).append('\n');
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      level.entities = null;
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Воронка в начале координат, ящик перед носиком и над ней, иногда вторая воронка выше. */
   private static void build(ClickOracle.MockLevel level, ClickOracle.SplitMix random) {
      BlockPos at = new BlockPos(0, Y, 0);
      Direction facing = facing(random);
      level.blocks.put(at, hopper(facing, random));
      put(level, at.relative(facing), random);
      BlockPos above = at.above();
      put(level, above, random);
      if (level.blocks.getOrDefault(above, Blocks.AIR.defaultBlockState()).is(Blocks.HOPPER)) {
         // цепочка: верхняя сыплет в нижнюю или вбок
         BlockState upper = level.blocks.get(above);
         Direction turn = upper.getValue(HopperBlock.FACING);
         BlockPos front = above.relative(turn);
         if (!level.blocks.containsKey(front)) put(level, front, random);
         if (!level.blocks.containsKey(above.above())) put(level, above.above(), random);
      }
   }

   private static Direction facing(ClickOracle.SplitMix random) {
      Direction[] ways = {Direction.DOWN, Direction.DOWN, Direction.NORTH, Direction.SOUTH, Direction.WEST,
         Direction.EAST};
      return ways[random.below(ways.length)];
   }

   private static BlockState hopper(Direction facing, ClickOracle.SplitMix random) {
      return Blocks.HOPPER.defaultBlockState()
         .setValue(HopperBlock.FACING, facing)
         .setValue(HopperBlock.ENABLED, random.below(8) != 0);
   }

   private static void put(ClickOracle.MockLevel level, BlockPos pos, ClickOracle.SplitMix random) {
      if (level.blocks.containsKey(pos)) return;
      Block[] kinds = {Blocks.AIR, Blocks.CHEST, Blocks.CHEST, Blocks.BARREL, Blocks.SHULKER_BOX,
         Blocks.DISPENSER, Blocks.DROPPER, Blocks.HOPPER, Blocks.HOPPER, Blocks.FURNACE, Blocks.SMOKER,
         Blocks.DECORATED_POT, Blocks.OAK_SHELF, Blocks.CHISELED_BOOKSHELF, Blocks.BREWING_STAND,
         Blocks.BREWING_STAND, Blocks.CRAFTER, Blocks.CRAFTER, Blocks.JUKEBOX, Blocks.COMPOSTER,
         Blocks.COMPOSTER};
      Block block = kinds[random.below(kinds.length)];
      if (block == Blocks.AIR) return;
      BlockState state = block == Blocks.HOPPER ? hopper(facing(random), random) : block.defaultBlockState();
      if (block == Blocks.CHEST && random.below(3) == 0) {
         // большой сундук: вторая половина по часовой стрелке от левой
         Direction front = state.getValue(ChestBlock.FACING);
         boolean left = random.below(2) == 0;
         BlockPos other = pos.relative(left ? front.getClockWise() : front.getCounterClockWise());
         if (!level.blocks.containsKey(other) && !other.equals(new BlockPos(0, Y, 0))) {
            level.blocks.put(other, state.setValue(ChestBlock.TYPE, left ? ChestType.RIGHT : ChestType.LEFT));
            state = state.setValue(ChestBlock.TYPE, left ? ChestType.LEFT : ChestType.RIGHT);
            fill(level, other, random);
         }
      }
      if (block == Blocks.COMPOSTER) {
         state = state.setValue(net.minecraft.world.level.block.ComposterBlock.LEVEL, random.below(9));
         level.blocks.put(pos, state);
         return;
      }
      level.blocks.put(pos, state);
      fill(level, pos, random);
      if (level.getBlockEntity(pos) instanceof net.minecraft.world.level.block.entity.CrafterBlockEntity crafter) {
         // выключаются только пустые ячейки
         for (int slot = 0; slot < 9; slot++) {
            if (random.below(4) == 0) crafter.setSlotState(slot, false);
         }
      }
   }

   /** Слоты: часто пусто, бывает почти полный ящик. */
   private static void fill(ClickOracle.MockLevel level, BlockPos pos, ClickOracle.SplitMix random) {
      Container box = (Container) level.getBlockEntity(pos);
      int mood = random.below(4);
      for (int slot = 0; slot < box.getContainerSize(); slot++) {
         boolean used = mood == 0 ? false : mood == 3 ? random.below(12) != 0 : random.below(8) < mood;
         if (!used) continue;
         Item[] stuff = stuff();
         Item item = stuff[random.below(stuff.length)];
         int max = new ItemStack(item).getMaxStackSize();
         int count = mood == 3 && random.below(3) != 0 ? max : 1 + random.below(max);
         ItemStack stack = new ItemStack(item, count);
         // в ящик кладется только то, что он держит
         if (box.canPlaceItem(slot, stack)) box.setItem(slot, stack);
      }
   }

   private static void simulate(StringBuilder out, ClickOracle.MockLevel level) {
      List<BlockPos> places = new ArrayList<>(level.blocks.keySet());
      places.sort((a, b) -> a.getY() != b.getY() ? a.getY() - b.getY()
         : a.getZ() != b.getZ() ? a.getZ() - b.getZ() : a.getX() - b.getX());
      List<HopperBlockEntity> hoppers = new ArrayList<>();
      Map<BlockPos, String> seen = new HashMap<>();
      for (BlockPos pos : places) {
         Object entity = level.getBlockEntity(pos);
         // в этом поле у крафтера выключенные ячейки
         int cooldown = -1;
         if (entity instanceof HopperBlockEntity hopper) {
            hoppers.add(hopper);
         }
         if (entity instanceof net.minecraft.world.level.block.entity.CrafterBlockEntity crafter) {
            cooldown = 0;
            for (int slot = 0; slot < 9; slot++) {
               if (crafter.isSlotDisabled(slot)) cooldown |= 1 << slot;
            }
         }
         String slots = slots(level, pos);
         seen.put(pos, slots);
         out.append(' ').append(pos.getX()).append(',').append(pos.getY()).append(',').append(pos.getZ())
            .append(',').append(Block.BLOCK_STATE_REGISTRY.getId(level.getBlockState(pos)))
            .append(',').append(cooldown).append(',').append(slots);
      }
      out.append(" |");
      for (int tick = 1; tick <= TICKS; tick++) {
         level.now = tick;
         for (HopperBlockEntity hopper : hoppers) {
            BlockPos pos = hopper.getBlockPos();
            HopperBlockEntity.pushItemsTick(level, pos, level.getBlockState(pos), hopper);
         }
         for (BlockPos pos : places) {
            String slots = slots(level, pos);
            if (slots.equals(seen.get(pos))) continue;
            seen.put(pos, slots);
            out.append(' ').append(tick).append(':').append(pos.getX()).append(',').append(pos.getY())
               .append(',').append(pos.getZ()).append(',').append(slots);
         }
      }
   }

   /** Слоты ящика; у компостера вместо них его уровень. */
   private static String slots(ClickOracle.MockLevel level, BlockPos pos) {
      BlockState state = level.getBlockState(pos);
      if (state.is(Blocks.COMPOSTER)) {
         return "level*" + state.getValue(net.minecraft.world.level.block.ComposterBlock.LEVEL);
      }
      Container box = (Container) level.getBlockEntity(pos);
      StringBuilder out = new StringBuilder();
      for (int slot = 0; slot < box.getContainerSize(); slot++) {
         ItemStack stack = box.getItem(slot);
         if (stack.isEmpty()) continue;
         if (out.length() > 0) out.append('+');
         out.append(slot).append('*').append(BuiltInRegistries.ITEM.getKey(stack.getItem())).append('*')
            .append(stack.getCount());
      }
      return out.length() == 0 ? "-" : out.toString();
   }
}
