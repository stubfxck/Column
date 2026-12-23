import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.chat.Component;
import net.minecraft.world.SimpleContainer;
import net.minecraft.world.entity.EntityEquipment;
import net.minecraft.world.entity.HumanoidArm;
import net.minecraft.world.entity.item.ItemEntity;
import net.minecraft.world.entity.player.Inventory;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.ChestMenu;
import net.minecraft.world.inventory.ContainerInput;
import net.minecraft.world.inventory.DispenserMenu;
import net.minecraft.world.inventory.HopperMenu;
import net.minecraft.world.inventory.ShulkerBoxMenu;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.Level;

/**
 * Клики по слотам хранилищ кодом ванили. Случай это меню со случайным наполнением и цепочка кликов;
 * после каждого клика пишется, что изменилось.
 */
final class MenuOracle {
   /** Заполняется после запуска реестров. */
   private static Item[] ITEMS;
   /** Число слотов хранилища по виду меню. */
   private static final int[] SIZES = {27, 54, 27, 5, 9};

   static final class Clicker extends Player {
      Inventory inventory;
      List<ItemStack> dropped;
      boolean creative;

      private Clicker() {
         super(null, null);
      }

      void enter(Level level) {
         setLevel(level);
         // иначе надевание брони пыталось бы проиграть звук в мире
         firstTick = true;
         creative = true;
      }

      @Override
      public Inventory getInventory() {
         return inventory;
      }

      @Override
      public ItemEntity drop(ItemStack stack, boolean thrownFromHand) {
         if (!stack.isEmpty()) dropped.add(stack.copy());
         return null;
      }

      @Override
      public boolean hasInfiniteMaterials() {
         return creative;
      }

      @Override
      public boolean canDropItems() {
         return true;
      }

      @Override
      public void handleCreativeModeItemDrop(ItemStack stack) {
      }

      @Override
      public GameType gameMode() {
         return creative ? GameType.CREATIVE : GameType.SURVIVAL;
      }

      @Override
      public HumanoidArm getMainArm() {
         return HumanoidArm.RIGHT;
      }
   }

   static void run(Path out, int cases) throws IOException {
      // реестры и обычные компоненты предметов
      OracleWorld.boot();
      ITEMS = new Item[] {
         Items.STONE, Items.OAK_PLANKS, Items.EGG, Items.ENDER_PEARL, Items.DIAMOND_SWORD, Items.SHULKER_BOX, Items.APPLE,
         Items.BUCKET, Items.WATER_BUCKET
      };
      try (var w = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
         StringBuilder palette = new StringBuilder("items");
         for (Item item : ITEMS) {
            var stack = new ItemStack(item);
            palette.append(' ').append(BuiltInRegistries.ITEM.getId(item)).append(':').append(stack.getMaxStackSize())
                  .append(':').append(item.canFitInsideContainerItems() ? 1 : 0);
         }
         w.print(palette.append('\n'));
         for (int n = 0; n < cases; n++) {
            write(w, n, new Random(n * 7919L + 17));
         }
      }
   }

   /** Игрок без мира и без конструктора: клики спрашивают у него только инвентарь и права. */
   static Clicker clicker() {
      try {
         var field = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
         field.setAccessible(true);
         var unsafe = (sun.misc.Unsafe) field.get(null);
         var player = (Clicker) unsafe.allocateInstance(Clicker.class);
         // перед особым поведением предмета клик спрашивает у мира набор возможностей
         player.enter((ClickOracle.MockLevel) unsafe.allocateInstance(ClickOracle.MockLevel.class));
         player.dropped = new ArrayList<>();
         // броня спрашивает тип того, на кого надевается
         FeatureOracle.setField(unsafe, player, "type", net.minecraft.world.entity.EntityTypes.PLAYER);
         player.inventory = new Inventory(player, new EntityEquipment());
         return player;
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   private static ItemStack random(Random r, boolean shulkers) {
      Item item = ITEMS[r.nextInt(ITEMS.length)];
      if (!shulkers && item == Items.SHULKER_BOX) item = Items.STONE;
      var stack = new ItemStack(item);
      int max = stack.getMaxStackSize();
      stack.setCount(r.nextInt(4) == 0 ? max : 1 + r.nextInt(r.nextBoolean() ? Math.min(max, 4) : max));
      if (r.nextInt(8) == 0) stack.set(DataComponents.CUSTOM_NAME, Component.literal("a"));
      return stack;
   }

   private static String text(ItemStack stack) {
      if (stack.isEmpty()) return "-";
      int variant = stack.has(DataComponents.CUSTOM_NAME) ? 1 : 0;
      return BuiltInRegistries.ITEM.getId(stack.getItem()) + "," + stack.getCount() + "," + variant;
   }

   private static void write(PrintWriter w, int n, Random r) {
      int kind = r.nextInt(SIZES.length);
      int size = SIZES[kind];
      var player = clicker();
      var container = new SimpleContainer(size);
      int selected = r.nextInt(9);
      player.inventory.setSelectedSlot(selected);
      // пустой инвентарь редок, забитый тоже: в нем срабатывают остатки
      int density = 1 + r.nextInt(8);
      for (int i = 0; i < size; i++) {
         if (r.nextInt(9) < density) container.setItem(i, random(r, kind != 2));
      }
      for (int i = 0; i < 36; i++) {
         if (r.nextInt(9) < density) player.inventory.setItem(i, random(r, true));
      }
      if (r.nextInt(3) == 0) player.inventory.setItem(40, random(r, true));
      AbstractContainerMenu menu = switch (kind) {
         case 0 -> ChestMenu.threeRows(1, player.inventory, container);
         case 1 -> ChestMenu.sixRows(1, player.inventory, container);
         case 2 -> new ShulkerBoxMenu(1, player.inventory, container);
         case 3 -> new HopperMenu(1, player.inventory, container);
         default -> new DispenserMenu(1, player.inventory, container);
      };
      if (r.nextInt(3) == 0) menu.setCarried(random(r, true));

      int slots = menu.slots.size();
      List<String> state = new ArrayList<>();
      for (int i = 0; i < slots; i++) state.add(text(menu.getSlot(i).getItem()));
      String offhand = text(player.inventory.getItem(40));
      String carried = text(menu.getCarried());
      StringBuilder line = new StringBuilder();
      line.append(n).append(' ').append(kind).append(' ').append(selected).append(" |");
      for (int i = 0; i < slots; i++) {
         if (!state.get(i).equals("-")) line.append(' ').append(i).append('=').append(state.get(i));
      }
      line.append(" o=").append(offhand).append(" c=").append(carried).append(" |");

      List<int[]> clicks = new ArrayList<>();
      int total = 8 + r.nextInt(16);
      while (clicks.size() < total) {
         clicks(r, menu, slots, clicks);
      }
      for (int[] click : clicks) {
         player.dropped.clear();
         menu.clicked(click[0], click[1], ContainerInput.values()[click[2]], player);
         line.append(' ').append(click[0]).append(' ').append(click[1]).append(' ').append(click[2]).append(':');
         for (int i = 0; i < slots; i++) {
            String now = text(menu.getSlot(i).getItem());
            if (!now.equals(state.get(i))) {
               line.append(' ').append(i).append('=').append(now);
               state.set(i, now);
            }
         }
         String hand = text(player.inventory.getItem(40));
         if (!hand.equals(offhand)) line.append(" o=").append(hand);
         offhand = hand;
         String held = text(menu.getCarried());
         if (!held.equals(carried)) line.append(" c=").append(held);
         carried = held;
         for (ItemStack stack : player.dropped) line.append(" d=").append(text(stack));
         line.append(" ;");
      }
      w.print(line.append('\n'));
   }

   /** Один осмысленный жест: щелчок или целое растаскивание. */
   private static void clicks(Random r, AbstractContainerMenu menu, int slots, List<int[]> out) {
      int slot = slot(r, menu, slots);
      switch (r.nextInt(12)) {
         case 0, 1, 2 -> out.add(new int[] {r.nextInt(12) == 0 ? -999 : slot, r.nextInt(2), 0});
         case 3, 4 -> out.add(new int[] {slot, r.nextInt(2), 1});
         case 5 -> out.add(new int[] {slot, r.nextInt(4) == 0 ? 40 : r.nextInt(9), 2});
         case 6 -> out.add(new int[] {slot, 2, 3});
         case 7 -> out.add(new int[] {slot, r.nextInt(2), 4});
         case 8 -> {
            // двойной щелчок: взять и собрать
            out.add(new int[] {slot, 0, 0});
            out.add(new int[] {slot, r.nextInt(2), 6});
         }
         default -> {
            int type = r.nextInt(3);
            out.add(new int[] {slot, r.nextInt(2), 0});
            out.add(new int[] {-999, AbstractContainerMenu.getQuickcraftMask(0, type), 5});
            int painted = r.nextInt(8);
            for (int i = 0; i < painted; i++) {
               out.add(new int[] {r.nextInt(slots), AbstractContainerMenu.getQuickcraftMask(1, type), 5});
            }
            // изредка растаскивание обрывается посторонним щелчком
            if (r.nextInt(10) == 0) out.add(new int[] {r.nextInt(slots), 0, 0});
            out.add(new int[] {-999, AbstractContainerMenu.getQuickcraftMask(2, type), 5});
         }
      }
   }

   /** Чаще занятый слот, иначе любой. */
   private static int slot(Random r, AbstractContainerMenu menu, int slots) {
      int slot = r.nextInt(slots);
      for (int i = 0; i < 3 && !menu.getSlot(slot).hasItem(); i++) slot = r.nextInt(slots);
      return slot;
   }
}
