import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.Registries;
import net.minecraft.world.inventory.LoomMenu;
import net.minecraft.world.item.DyeColor;
import net.minecraft.world.level.block.entity.BannerPatternLayers;
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.AnvilMenu;
import net.minecraft.world.inventory.ContainerInput;
import net.minecraft.world.inventory.GrindstoneMenu;
import net.minecraft.world.inventory.SmithingMenu;
import net.minecraft.world.inventory.StonecutterMenu;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.crafting.Ingredient;
import net.minecraft.world.item.crafting.Recipe;
import net.minecraft.world.item.crafting.RecipeHolder;
import net.minecraft.world.item.crafting.SmithingRecipe;
import net.minecraft.world.item.crafting.SmithingTrimRecipe;
import net.minecraft.world.item.crafting.StonecutterRecipe;
import net.minecraft.world.item.enchantment.Enchantment;
import net.minecraft.world.item.enchantment.EnchantmentHelper;

/**
 * Щелчки по камнерезу, кузнечному столу, точилу и наковальне кодом ванили. Случай это начальное
 * содержимое окна и цепочка щелчков, после каждого записано изменившееся. Щелчок вида 9 это кнопка
 * выбора рецепта, вида 10 это новое имя из поля наковальни.
 */
final class StationOracle {
   private static final List<StonecutterRecipe> CUTS = new ArrayList<>();
   private static final List<SmithingRecipe> SMITHS = new ArrayList<>();
   private static CraftOracle.CraftLevel level;

   /** Что пишут в поле наковальни; номер -1 это нынешнее имя предмета. */
   private static final String[] NAMES = {"", "   ", "a", "b", "Blade", "Iron Sword", "a\u00a7b", "x".repeat(50), "x".repeat(51), "Book"};

   static void run(Path golden, int cases) throws IOException {
      Path stonecutter = golden.resolve("stonecutter_menus.txt");
      Path smithing = golden.resolve("smithing_menus.txt");
      CraftOracle.boot();
      List<RecipeHolder<?>> all = new ArrayList<>();
      for (var entry : CraftOracle.parsed().entrySet()) {
         Recipe<?> recipe = entry.getValue();
         if (recipe instanceof StonecutterRecipe r) CUTS.add(r);
         else if (recipe instanceof SmithingRecipe r) SMITHS.add(r);
         else continue;
         all.add(new RecipeHolder<>(ResourceKey.create(Registries.RECIPE, entry.getKey()), recipe));
      }
      level = CraftOracle.world(all);
      level.recipes.finalizeRecipeLoading(FeatureFlags.VANILLA_SET);
      try (var w = new PrintWriter(Files.newBufferedWriter(stonecutter, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) cut(w, n, new Random(n * 7001L + 3));
      }
      try (var w = new PrintWriter(Files.newBufferedWriter(smithing, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) smith(w, n, new Random(n * 5003L + 9));
      }
      try (var w = new PrintWriter(Files.newBufferedWriter(golden.resolve("grindstone_menus.txt"), StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) grind(w, n, new Random(n * 3011L + 5));
      }
      try (var w = new PrintWriter(Files.newBufferedWriter(golden.resolve("anvil_menus.txt"), StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) anvil(w, n, new Random(n * 9001L + 11));
      }
      try (var w = new PrintWriter(Files.newBufferedWriter(golden.resolve("loom_menus.txt"), StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) loom(w, n, new Random(n * 1009L + 13));
      }
      System.out.println("рецептов камнереза: " + CUTS.size() + ", кузнечного стола: " + SMITHS.size());
   }

   @SuppressWarnings("deprecation")
   private static ItemStack of(Random r, Ingredient ingredient) {
      var items = ingredient.items().toList();
      return new ItemStack(CraftOracle.any(r, items).value());
   }

   private static ItemStack counted(Random r, ItemStack stack) {
      int max = stack.getMaxStackSize();
      if (max > 1) stack.setCount(r.nextInt(5) == 0 ? max : 1 + r.nextInt(r.nextBoolean() ? Math.min(max, 4) : max));
      return stack;
   }

   /** Вещь с износом, именем или уже с отделкой: что-то из этого переходит в итог. */
   private static ItemStack marked(Random r, ItemStack stack) {
      if (stack.isDamageableItem() && r.nextInt(3) == 0) stack.setDamageValue(1 + r.nextInt(stack.getMaxDamage() - 1));
      if (r.nextInt(6) == 0) CraftOracle.name(stack);
      if (r.nextInt(5) == 0) {
         var recipe = CraftOracle.any(r, SMITHS.stream().filter(s -> s instanceof SmithingTrimRecipe).toList());
         var material = of(r, recipe.additionIngredient().orElseThrow());
         var trimmed = recipe.assemble(new net.minecraft.world.item.crafting.SmithingRecipeInput(
               of(r, recipe.templateIngredient().orElseThrow()), stack, material));
         if (!trimmed.isEmpty()) {
            var trim = trimmed.get(DataComponents.TRIM);
            if (stack.has(DataComponents.PROVIDES_TRIM_MATERIAL) || trim != null) stack.set(DataComponents.TRIM, trim);
         }
      }
      return stack;
   }

   private static final Item[] JUNK_NAMES() {
      return new Item[] {Items.DIRT, Items.STICK, Items.IRON_INGOT, Items.COBBLESTONE, Items.STONE};
   }

   private static void fill(Random r, AbstractContainerMenu menu, MenuOracle.Clicker player, int main,
         java.util.function.Supplier<ItemStack> pocket) {
      int density = 1 + r.nextInt(8);
      for (int i = main; i < main + 36; i++) {
         if (r.nextInt(9) < density) menu.getSlot(i).set(pocket.get());
      }
      if (r.nextInt(3) == 0) player.inventory.setItem(40, pocket.get());
      if (r.nextInt(4) == 0) menu.setCarried(pocket.get());
   }

   private static void cut(PrintWriter w, int n, Random r) {
      var player = MenuOracle.clicker();
      player.enter(level);
      player.creative = r.nextInt(5) == 0;
      int selected = r.nextInt(9);
      player.inventory.setSelectedSlot(selected);
      var menu = new StonecutterMenu(1, player.inventory);
      // несколько сырьевых предметов на случай, чтобы смена и докладывание случались часто
      List<Item> inputs = new ArrayList<>();
      for (int i = 0; i < 3; i++) inputs.add(of(r, CraftOracle.any(r, CUTS).input()).getItem());
      java.util.function.Supplier<ItemStack> pocket = () -> {
         Item item = r.nextInt(3) == 0 ? CraftOracle.any(r, List.of(JUNK_NAMES())) : CraftOracle.any(r, inputs);
         var stack = counted(r, new ItemStack(item));
         if (r.nextInt(12) == 0) CraftOracle.name(stack);
         return stack;
      };
      fill(r, menu, player, 2, pocket);
      if (r.nextInt(5) > 0) menu.getSlot(0).set(counted(r, new ItemStack(CraftOracle.any(r, inputs))));
      if (menu.getNumberOfVisibleRecipes() > 0 && r.nextInt(4) > 0) {
         menu.clickMenuButton(player, r.nextInt(menu.getNumberOfVisibleRecipes()));
      }
      play(w, n, r, menu, player, 2, () -> menu.getSelectedRecipeIndex(), menu.getSelectedRecipeIndex(), () -> {
         int visible = menu.getNumberOfVisibleRecipes();
         return r.nextInt(6) == 0 ? r.nextInt(visible + 3) - 1 : r.nextInt(Math.max(visible, 1));
      });
   }

   private static void smith(PrintWriter w, int n, Random r) {
      var player = MenuOracle.clicker();
      player.enter(level);
      player.creative = r.nextInt(5) == 0;
      int selected = r.nextInt(9);
      player.inventory.setSelectedSlot(selected);
      var menu = new SmithingMenu(1, player.inventory);
      var recipe = CraftOracle.any(r, SMITHS);
      var other = CraftOracle.any(r, SMITHS);
      java.util.function.Supplier<ItemStack> template = () -> of(r, (r.nextBoolean() ? recipe : other).templateIngredient().orElseThrow());
      java.util.function.Supplier<ItemStack> base = () -> marked(r, of(r, (r.nextBoolean() ? recipe : other).baseIngredient()));
      java.util.function.Supplier<ItemStack> addition = () -> of(r, (r.nextBoolean() ? recipe : other).additionIngredient().orElseThrow());
      java.util.function.Supplier<ItemStack> pocket = () -> switch (r.nextInt(7)) {
         case 0, 1 -> counted(r, template.get());
         case 2 -> base.get();
         case 3, 4 -> counted(r, addition.get());
         default -> counted(r, new ItemStack(CraftOracle.any(r, List.of(JUNK_NAMES()))));
      };
      fill(r, menu, player, 4, pocket);
      if (r.nextInt(5) > 0) menu.getSlot(0).set(counted(r, template.get()));
      if (r.nextInt(5) > 0) menu.getSlot(1).set(base.get());
      if (r.nextInt(5) > 0) menu.getSlot(2).set(counted(r, addition.get()));
      play(w, n, r, menu, player, 4, () -> menu.hasRecipeError() ? 1 : 0, menu.hasRecipeError() ? 1 : 0, null);
   }

   private static final Item[] GEAR() {
      return new Item[] {Items.DIAMOND_SWORD, Items.IRON_SWORD, Items.IRON_PICKAXE, Items.GOLDEN_AXE,
         Items.BOW, Items.CROSSBOW, Items.TRIDENT, Items.FISHING_ROD, Items.SHEARS, Items.LEATHER_CHESTPLATE,
         Items.IRON_HELMET, Items.DIAMOND_BOOTS, Items.NETHERITE_LEGGINGS, Items.TURTLE_HELMET, Items.ELYTRA,
         Items.SHIELD, Items.MACE, Items.WOLF_ARMOR, Items.BRUSH, Items.WOODEN_HOE, Items.STONE_SHOVEL,
         Items.BOOK, Items.ENCHANTED_BOOK, Items.STICK, Items.CARVED_PUMPKIN};
   }
   private static final Item[] MATERIALS() {
      return new Item[] {Items.IRON_INGOT, Items.DIAMOND, Items.GOLD_INGOT, Items.NETHERITE_INGOT,
         Items.LEATHER, Items.OAK_PLANKS, Items.BIRCH_PLANKS, Items.COBBLESTONE, Items.BLACKSTONE, Items.PHANTOM_MEMBRANE,
         Items.TURTLE_SCUTE, Items.ARMADILLO_SCUTE, Items.BREEZE_ROD, Items.STRING};
   }

   /** Вещь для столов: с износом, чарами, надбавкой или именем. */
   @SuppressWarnings("deprecation")
   private static ItemStack tooled(Random r, Item item) {
      var stack = new ItemStack(item);
      if (stack.isDamageableItem() && r.nextInt(3) > 0) stack.setDamageValue(1 + r.nextInt(stack.getMaxDamage() - 1));
      boolean book = item == Items.ENCHANTED_BOOK;
      if (book || r.nextInt(2) == 0) {
         var all = CraftOracle.enchantments();
         var fitting = all.stream().filter(e -> e.value().canEnchant(new ItemStack(item))).toList();
         int count = 1 + r.nextInt(r.nextInt(4) == 0 ? 5 : 2);
         for (int i = 0; i < count; i++) {
            var chosen = !fitting.isEmpty() && r.nextInt(3) > 0 ? CraftOracle.any(r, fitting) : CraftOracle.any(r, all);
            int level = r.nextInt(8) == 0 ? chosen.value().getMaxLevel() + 1 : 1 + r.nextInt(chosen.value().getMaxLevel());
            // несовместимых вместе не кладем: ваниль обходит их в порядке хэшей объектов, то есть как придется
            if (EnchantmentHelper.getEnchantmentsForCrafting(stack).keySet().stream()
                  .anyMatch(other -> !other.equals(chosen) && !Enchantment.areCompatible(chosen, other))) continue;
            stack.enchant(chosen, level);
         }
      }
      if (r.nextInt(5) == 0) stack.set(DataComponents.REPAIR_COST, new int[] {1, 3, 7, 15, 31, 63, 1000}[r.nextInt(7)]);
      if (r.nextInt(7) == 0) {
         stack.set(DataComponents.CUSTOM_NAME, net.minecraft.network.chat.Component.literal(r.nextBoolean() ? "a" : "Blade"));
      }
      return stack;
   }

   /** Карманы одного случая крутятся вокруг одной вещи, чтобы починка и слияние случались часто. */
   private static java.util.function.Supplier<ItemStack> workshop(Random r) {
      Item main = CraftOracle.any(r, List.of(GEAR()));
      var fitting = java.util.Arrays.stream(MATERIALS())
            .filter(m -> new ItemStack(main).isValidRepairItem(new ItemStack(m)))
            .toList();
      return () -> switch (r.nextInt(10)) {
         case 0, 1, 2, 3 -> stacked(r, tooled(r, main));
         case 4, 5 -> tooled(r, Items.ENCHANTED_BOOK);
         case 6, 7 -> counted(r, new ItemStack(fitting.isEmpty() || r.nextInt(4) == 0
               ? CraftOracle.any(r, List.of(MATERIALS())) : CraftOracle.any(r, fitting)));
         case 8 -> stacked(r, tooled(r, CraftOracle.any(r, List.of(GEAR()))));
         default -> counted(r, new ItemStack(CraftOracle.any(r, List.of(JUNK_NAMES()))));
      };
   }

   /** Чаров на стопке не бывает: с ними порядок обхода снова стал бы случайным. */
   private static ItemStack stacked(Random r, ItemStack stack) {
      return EnchantmentHelper.hasAnyEnchantments(stack) ? stack : counted(r, stack);
   }

   private static void grind(PrintWriter w, int n, Random r) {
      var player = MenuOracle.clicker();
      player.enter(level);
      player.creative = r.nextInt(5) == 0;
      int selected = r.nextInt(9);
      player.inventory.setSelectedSlot(selected);
      var menu = new GrindstoneMenu(1, player.inventory);
      var pocket = workshop(r);
      fill(r, menu, player, 3, pocket);
      for (int i = 0; i < 2; i++) {
         if (r.nextInt(4) > 0) {
            var stack = pocket.get();
            if (menu.getSlot(i).mayPlace(stack)) menu.getSlot(i).set(stack);
         }
      }
      play(w, n, r, menu, player, 3, () -> 0, 0, null);
   }

   private static void anvil(PrintWriter w, int n, Random r) {
      var player = MenuOracle.clicker();
      player.enter(level);
      player.creative = r.nextInt(4) == 0;
      player.experienceLevel = r.nextInt(3) == 0 ? r.nextInt(6) : 20 + r.nextInt(60);
      int selected = r.nextInt(9);
      player.inventory.setSelectedSlot(selected);
      var menu = new AnvilMenu(1, player.inventory);
      var pocket = workshop(r);
      fill(r, menu, player, 3, pocket);
      for (int i = 0; i < 2; i++) {
         if (r.nextInt(5) > 0) menu.getSlot(i).set(pocket.get());
      }
      play(w, n, r, menu, player, 3, menu::getCost, menu.getCost(), null);
   }

   private static final Item[] STENCILS() {
      return new Item[] {Items.FLOWER_BANNER_PATTERN, Items.CREEPER_BANNER_PATTERN, Items.SKULL_BANNER_PATTERN,
         Items.MOJANG_BANNER_PATTERN, Items.GLOBE_BANNER_PATTERN, Items.PIGLIN_BANNER_PATTERN, Items.FLOW_BANNER_PATTERN,
         Items.GUSTER_BANNER_PATTERN, Items.FIELD_MASONED_BANNER_PATTERN, Items.BORDURE_INDENTED_BANNER_PATTERN};
   }

   /** Знамя, иногда уже с узорами, вплоть до предельных шести. */
   private static ItemStack flag(Random r, DyeColor color) {
      var stack = new ItemStack(Items.BANNER.pick(color));
      if (r.nextInt(3) == 0) {
         var all = CraftOracle.registries.lookupOrThrow(Registries.BANNER_PATTERN).listElements().toList();
         var layers = new BannerPatternLayers.Builder();
         int count = r.nextInt(3) == 0 ? 6 : 1 + r.nextInt(5);
         for (int i = 0; i < count; i++) layers.add(CraftOracle.any(r, all), DyeColor.byId(r.nextInt(16)));
         stack.set(DataComponents.BANNER_PATTERNS, layers.build());
      }
      return stack;
   }

   private static void loom(PrintWriter w, int n, Random r) {
      var player = MenuOracle.clicker();
      player.enter(level);
      player.creative = r.nextInt(5) == 0;
      int selected = r.nextInt(9);
      player.inventory.setSelectedSlot(selected);
      var menu = new LoomMenu(1, player.inventory);
      DyeColor base = DyeColor.byId(r.nextInt(16));
      DyeColor ink = DyeColor.byId(r.nextInt(16));
      Item stencil = CraftOracle.any(r, List.of(STENCILS()));
      java.util.function.Supplier<ItemStack> pocket = () -> switch (r.nextInt(12)) {
         case 0, 1, 2 -> counted(r, flag(r, base));
         case 3 -> counted(r, flag(r, DyeColor.byId(r.nextInt(16))));
         case 4, 5 -> counted(r, new ItemStack(Items.DYE.pick(ink)));
         case 6 -> counted(r, new ItemStack(Items.DYE.pick(DyeColor.byId(r.nextInt(16)))));
         case 7, 8 -> new ItemStack(stencil);
         case 9 -> new ItemStack(CraftOracle.any(r, List.of(STENCILS())));
         default -> counted(r, new ItemStack(CraftOracle.any(r, List.of(JUNK_NAMES()))));
      };
      fill(r, menu, player, 4, pocket);
      if (r.nextInt(6) > 0) menu.getSlot(0).set(counted(r, flag(r, base)));
      if (r.nextInt(6) > 0) menu.getSlot(1).set(counted(r, new ItemStack(Items.DYE.pick(ink))));
      if (r.nextInt(3) == 0) menu.getSlot(2).set(new ItemStack(stencil));
      if (!menu.getSelectablePatterns().isEmpty() && r.nextInt(3) > 0) {
         menu.clickMenuButton(player, r.nextInt(menu.getSelectablePatterns().size()));
      }
      play(w, n, r, menu, player, 4, menu::getSelectedBannerPatternIndex, menu.getSelectedBannerPatternIndex(), () -> {
         int visible = menu.getSelectablePatterns().size();
         return r.nextInt(6) == 0 ? r.nextInt(visible + 3) - 1 : r.nextInt(Math.max(visible, 1));
      });
   }

   private static void play(PrintWriter w, int n, Random r, AbstractContainerMenu menu, MenuOracle.Clicker player, int inputs,
         java.util.function.IntSupplier data, int initial, java.util.function.IntSupplier button) {
      AnvilMenu forge = menu instanceof AnvilMenu a ? a : null;
      int levels = player.experienceLevel;
      int size = menu.slots.size();
      List<String> state = new ArrayList<>();
      for (int i = 0; i < size; i++) state.add(CraftOracle.text(menu.getSlot(i).getItem()));
      String offhand = CraftOracle.text(player.inventory.getItem(40));
      String carried = CraftOracle.text(menu.getCarried());
      int value = initial;
      var line = new StringBuilder();
      line.append(n).append(' ').append(player.creative ? 1 : 0).append(' ').append(player.inventory.getSelectedSlot()).append(' ')
            .append(value);
      if (forge != null) line.append(' ').append(levels);
      line.append(" |");
      for (int i = 0; i < size; i++) {
         if (!state.get(i).equals("-")) line.append(' ').append(i).append('=').append(state.get(i));
      }
      line.append(" o=").append(offhand).append(" c=").append(carried).append(" |");

      List<int[]> clicks = new ArrayList<>();
      int total = 8 + r.nextInt(16);
      while (clicks.size() < total) {
         if (button != null && r.nextInt(5) == 0) clicks.add(new int[] {0, 0, 9});
         else if (forge != null && r.nextInt(5) == 0) clicks.add(new int[] {0, r.nextInt(NAMES.length + 1) - 1, 10});
         else CraftOracle.clicks(r, size, inputs, clicks);
      }
      for (int[] click : clicks) {
         player.dropped.clear();
         String typed = null;
         if (click[2] == 10) {
            typed = click[1] < 0 ? menu.getSlot(0).getItem().getHoverName().getString() : NAMES[click[1]];
            forge.setItemName(typed);
         } else if (click[2] == 9) {
            click[1] = button.getAsInt();
            menu.clickMenuButton(player, click[1]);
         } else {
            menu.clicked(click[0], click[1], ContainerInput.values()[click[2]], player);
         }
         line.append(' ').append(click[0]).append(' ').append(click[1]).append(' ').append(click[2]).append(':');
         if (typed != null) line.append(" m=").append(typed.replace(' ', '~'));
         for (int i = 0; i < size; i++) {
            String now = CraftOracle.text(menu.getSlot(i).getItem());
            if (!now.equals(state.get(i))) {
               line.append(' ').append(i).append('=').append(now);
               state.set(i, now);
            }
         }
         String hand = CraftOracle.text(player.inventory.getItem(40));
         if (!hand.equals(offhand)) line.append(" o=").append(hand);
         offhand = hand;
         String held = CraftOracle.text(menu.getCarried());
         if (!held.equals(carried)) line.append(" c=").append(held);
         carried = held;
         for (ItemStack stack : player.dropped) line.append(" d=").append(CraftOracle.text(stack));
         int now = data.getAsInt();
         if (now != value) line.append(" p=").append(now);
         value = now;
         if (player.experienceLevel != levels) {
            levels = player.experienceLevel;
            line.append(" l=").append(levels);
         }
         line.append(" ;");
      }
      w.print(line.append('\n'));
   }
}
