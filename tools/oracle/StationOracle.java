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
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.ContainerInput;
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

/**
 * Щелчки по камнерезу и кузнечному столу кодом ванили. Случай это начальное содержимое окна и
 * цепочка щелчков, после каждого записано изменившееся. Щелчок вида 9 это кнопка выбора рецепта.
 */
final class StationOracle {
   private static final List<StonecutterRecipe> CUTS = new ArrayList<>();
   private static final List<SmithingRecipe> SMITHS = new ArrayList<>();
   private static CraftOracle.CraftLevel level;

   static void run(Path stonecutter, Path smithing, int cases) throws IOException {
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

   private static void play(PrintWriter w, int n, Random r, AbstractContainerMenu menu, MenuOracle.Clicker player, int inputs,
         java.util.function.IntSupplier data, int initial, java.util.function.IntSupplier button) {
      int size = menu.slots.size();
      List<String> state = new ArrayList<>();
      for (int i = 0; i < size; i++) state.add(CraftOracle.text(menu.getSlot(i).getItem()));
      String offhand = CraftOracle.text(player.inventory.getItem(40));
      String carried = CraftOracle.text(menu.getCarried());
      int value = initial;
      var line = new StringBuilder();
      line.append(n).append(' ').append(player.creative ? 1 : 0).append(' ').append(player.inventory.getSelectedSlot()).append(' ')
            .append(value).append(" |");
      for (int i = 0; i < size; i++) {
         if (!state.get(i).equals("-")) line.append(' ').append(i).append('=').append(state.get(i));
      }
      line.append(" o=").append(offhand).append(" c=").append(carried).append(" |");

      List<int[]> clicks = new ArrayList<>();
      int total = 8 + r.nextInt(16);
      while (clicks.size() < total) {
         if (button != null && r.nextInt(5) == 0) clicks.add(new int[] {0, 0, 9});
         else CraftOracle.clicks(r, size, inputs, clicks);
      }
      for (int[] click : clicks) {
         player.dropped.clear();
         if (click[2] == 9) {
            click[1] = button.getAsInt();
            menu.clickMenuButton(player, click[1]);
         } else {
            menu.clicked(click[0], click[1], ContainerInput.values()[click[2]], player);
         }
         line.append(' ').append(click[0]).append(' ').append(click[1]).append(' ').append(click[2]).append(':');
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
         line.append(" ;");
      }
      w.print(line.append('\n'));
   }
}
