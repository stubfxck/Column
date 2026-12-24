import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;
import net.minecraft.core.BlockPos;
import net.minecraft.core.NonNullList;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.world.inventory.BrewingStandMenu;
import net.minecraft.world.inventory.SimpleContainerData;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.alchemy.PotionContents;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.BrewingStandBlock;
import net.minecraft.world.level.block.entity.BrewingStandBlockEntity;
import net.minecraft.world.level.block.state.BlockState;

/**
 * Варочная стойка кодом ванили. `brewing_ticks.txt`: случай это слоты со счетчиками, потом тики и
 * подмены слотов с состоянием после каждого. `brewing_menus.txt`: щелчки по ее окну.
 */
final class BrewingOracle {
   private static final BlockPos AT = new BlockPos(0, 64, 0);
   private static CraftOracle.CraftLevel level;
   private static final List<Item> INGREDIENTS = new ArrayList<>();

   private static final Item[] POTIONS = {Items.POTION, Items.SPLASH_POTION, Items.LINGERING_POTION};
   private static final Item[] COMMON = {
      Items.NETHER_WART, Items.NETHER_WART, Items.REDSTONE, Items.GLOWSTONE_DUST, Items.GUNPOWDER, Items.DRAGON_BREATH,
      Items.FERMENTED_SPIDER_EYE, Items.SUGAR
   };
   private static final Item[] OTHER = {Items.DIRT, Items.STICK, Items.APPLE, Items.BUCKET, Items.COAL};

   static void run(Path ticks, Path menus, int cases) throws IOException {
      CraftOracle.boot();
      level = CraftOracle.world(List.of());
      INGREDIENTS.clear();
      for (var item : BuiltInRegistries.ITEM) {
         if (level.potionBrewing().isIngredient(new ItemStack(item))) INGREDIENTS.add(item);
      }
      try (var w = new PrintWriter(Files.newBufferedWriter(ticks, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) ticking(w, new Random(n * 4001L + 17));
      }
      try (var w = new PrintWriter(Files.newBufferedWriter(menus, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) menu(w, n, new Random(n * 8009L + 19));
      }
      System.out.println("ингредиентов варки: " + INGREDIENTS.size());
   }

   /** Зелье в любой из трех форм, изредка без содержимого, или пустой пузырек. */
   private static ItemStack bottle(Random r) {
      if (r.nextInt(8) == 0) return new ItemStack(Items.GLASS_BOTTLE, r.nextInt(6) == 0 ? 2 + r.nextInt(5) : 1);
      Item item = POTIONS[r.nextInt(8) < 6 ? 0 : 1 + r.nextInt(2)];
      if (r.nextInt(12) == 0) return new ItemStack(item);
      var potions = BuiltInRegistries.POTION.listElements().toList();
      var potion = r.nextInt(3) == 0 ? net.minecraft.world.item.alchemy.Potions.WATER
            : r.nextInt(4) == 0 ? net.minecraft.world.item.alchemy.Potions.AWKWARD : CraftOracle.any(r, potions);
      return PotionContents.createItemStack(item, potion);
   }

   private static ItemStack ingredient(Random r) {
      Item item = r.nextInt(2) == 0 ? COMMON[r.nextInt(COMMON.length)]
            : r.nextInt(8) == 0 ? OTHER[r.nextInt(OTHER.length)] : CraftOracle.any(r, INGREDIENTS);
      return counted(r, item);
   }

   private static ItemStack counted(Random r, Item item) {
      var made = new ItemStack(item);
      int max = made.getMaxStackSize();
      made.setCount(r.nextInt(6) == 0 ? max : 1 + r.nextInt(Math.min(max, 3)));
      return made;
   }

   private static ItemStack fuel(Random r) {
      if (r.nextInt(8) == 0) return counted(r, OTHER[r.nextInt(OTHER.length)]);
      return counted(r, Items.BLAZE_POWDER);
   }

   private static java.lang.reflect.Field field(String name) {
      try {
         var field = BrewingStandBlockEntity.class.getDeclaredField(name);
         field.setAccessible(true);
         return field;
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   private static String state(BrewingStandBlockEntity stand) throws ReflectiveOperationException {
      var out = new StringBuilder();
      for (int i = 0; i < 5; i++) out.append(CraftOracle.text(stand.getItem(i))).append(' ');
      out.append(field("brewTime").getInt(stand)).append(' ').append(field("fuel").getInt(stand)).append(' ');
      BlockState block = level.getBlockState(AT);
      for (var property : BrewingStandBlock.HAS_BOTTLE) out.append(block.getValue(property) ? 1 : 0);
      out.append(' ').append(level.events);
      for (ItemStack item : level.dropped) out.append(' ').append(CraftOracle.text(item));
      return out.toString();
   }

   @SuppressWarnings("unchecked")
   private static void ticking(PrintWriter w, Random r) {
      try {
         level.blocks = new java.util.HashMap<>();
         level.mockRandom = net.minecraft.util.RandomSource.create(r.nextLong());
         BlockState block = Blocks.BREWING_STAND.defaultBlockState();
         level.blocks.put(AT, block);
         var stand = new BrewingStandBlockEntity(AT, block);
         stand.setLevel(level);
         var list = (NonNullList<ItemStack>) field("items").get(stand);
         for (int i = 0; i < 3; i++) {
            if (r.nextInt(3) > 0) list.set(i, bottle(r));
         }
         if (r.nextInt(4) > 0) list.set(3, ingredient(r));
         if (r.nextInt(2) == 0) list.set(4, fuel(r));
         int fuel = r.nextInt(2) == 0 ? 0 : 1 + r.nextInt(r.nextBoolean() ? 3 : 20);
         int time = !list.get(3).isEmpty() && r.nextInt(3) == 0 ? 1 + r.nextInt(r.nextBoolean() ? 5 : 400) : 0;
         field("fuel").setInt(stand, fuel);
         field("brewTime").setInt(stand, time);
         if (time > 0) field("ingredient").set(stand, list.get(3).getItem());
         level.events = 0;
         level.dropped = new ArrayList<>();
         var line = new StringBuilder();
         for (int i = 0; i < 5; i++) line.append(CraftOracle.text(list.get(i))).append(' ');
         line.append(time).append(' ').append(fuel).append(" |");
         for (int op = 4 + r.nextInt(8); op > 0; op--) {
            level.events = 0;
            level.dropped = new ArrayList<>();
            if (r.nextInt(5) < 3) {
               int ticks = r.nextInt(3) == 0 ? 1 + r.nextInt(3) : r.nextInt(4) == 0 ? 1 + r.nextInt(900) : 395 + r.nextInt(12);
               for (int i = 0; i < ticks; i++) BrewingStandBlockEntity.serverTick(level, AT, level.getBlockState(AT), stand);
               line.append(" t ").append(ticks);
            } else {
               int slot = r.nextInt(5);
               ItemStack put = r.nextInt(5) == 0 ? ItemStack.EMPTY : slot < 3 ? bottle(r) : slot == 3 ? ingredient(r) : fuel(r);
               line.append(" s ").append(slot).append(' ').append(CraftOracle.text(put));
               stand.setItem(slot, put);
            }
            line.append(" : ").append(state(stand)).append(" ;");
         }
         w.print(line.append('\n'));
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   private static void menu(PrintWriter w, int n, Random r) {
      var player = MenuOracle.clicker();
      player.enter(level);
      player.creative = r.nextInt(5) == 0;
      int selected = r.nextInt(9);
      player.inventory.setSelectedSlot(selected);
      var menu = new BrewingStandMenu(1, player.inventory, new net.minecraft.world.SimpleContainer(5), new SimpleContainerData(2));
      java.util.function.Supplier<ItemStack> pocket = () -> switch (r.nextInt(8)) {
         case 0, 1, 2 -> bottle(r);
         case 3, 4 -> ingredient(r);
         case 5 -> fuel(r);
         case 6 -> new ItemStack(Items.GLASS_BOTTLE, 1 + r.nextInt(64));
         default -> counted(r, OTHER[r.nextInt(OTHER.length)]);
      };
      StationOracle.fill(r, menu, player, 5, pocket);
      for (int i = 0; i < 5; i++) {
         if (r.nextInt(3) > 0) continue;
         var stack = pocket.get();
         if (!menu.getSlot(i).mayPlace(stack)) continue;
         if (i < 3) stack.setCount(1);
         menu.getSlot(i).set(stack);
      }
      StationOracle.play(w, n, r, menu, player, 5, () -> 0, 0, null);
   }
}
