import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.TreeMap;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.BlastFurnaceMenu;
import net.minecraft.world.inventory.ContainerInput;
import net.minecraft.world.inventory.FurnaceMenu;
import net.minecraft.world.inventory.SimpleContainerData;
import net.minecraft.world.inventory.SmokerMenu;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.crafting.AbstractCookingRecipe;
import net.minecraft.world.item.crafting.BlastingRecipe;
import net.minecraft.world.item.crafting.CampfireCookingRecipe;
import net.minecraft.world.item.crafting.RecipeManager;
import net.minecraft.world.item.crafting.RecipeType;
import net.minecraft.world.item.crafting.Ingredient;
import net.minecraft.world.item.crafting.Recipe;
import net.minecraft.world.item.crafting.RecipeHolder;
import net.minecraft.world.item.crafting.SingleItemRecipe;
import net.minecraft.world.item.crafting.SmeltingRecipe;
import net.minecraft.world.item.crafting.SmokingRecipe;
import net.minecraft.world.level.block.AbstractFurnaceBlock;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.entity.AbstractFurnaceBlockEntity;
import net.minecraft.world.level.block.entity.BlastFurnaceBlockEntity;
import net.minecraft.world.level.block.entity.CampfireBlockEntity;
import net.minecraft.world.level.block.entity.FuelValues;
import net.minecraft.world.level.block.entity.FurnaceBlockEntity;
import net.minecraft.world.level.block.entity.SmokerBlockEntity;
import net.minecraft.world.level.block.state.BlockState;

/**
 * Печи кодом ванили. `furnace_ticks.txt`: случай это содержимое и счетчики блока, потом тики и
 * подмены слотов с состоянием после каждого. `furnace_menus.txt`: щелчки по окнам трех печей.
 */
final class FurnaceOracle {
   private static final BlockPos AT = new BlockPos(0, 64, 0);
   private static final List<List<RecipeHolder<?>>> RECIPES = new ArrayList<>();
   private static CraftOracle.CraftLevel level;

   static void run(Path ticks, Path menus, int cases) throws IOException {
      CraftOracle.boot();
      var all = new ArrayList<RecipeHolder<?>>();
      for (int kind = 0; kind < 3; kind++) RECIPES.add(new ArrayList<>());
      for (var entry : CraftOracle.parsed().entrySet()) {
         Recipe<?> recipe = entry.getValue();
         int kind = recipe instanceof SmeltingRecipe ? 0 : recipe instanceof BlastingRecipe ? 1 : recipe instanceof SmokingRecipe ? 2 : -1;
         if (kind < 0) continue;
         var holder = new RecipeHolder<Recipe<?>>(ResourceKey.create(Registries.RECIPE, entry.getKey()), recipe);
         RECIPES.get(kind).add(holder);
         all.add(holder);
      }
      level = CraftOracle.world(all);
      level.recipes.finalizeRecipeLoading(net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS);
      level.fuel = FuelValues.vanillaBurnTimes(CraftOracle.registries, net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS);
      try (var w = new PrintWriter(Files.newBufferedWriter(ticks, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) ticking(w, new Random(n * 7919L + 23));
      }
      try (var w = new PrintWriter(Files.newBufferedWriter(menus, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) menu(w, n, new Random(n * 6007L + 29));
      }
      System.out.println("рецептов печей: " + all.size());
   }

   /**
    * Костер кодом ванили (`campfire_ticks.txt`): кладут еду, жарят и тушат. После каждого действия
    * четыре места, их счетчики и то, что за действие упало.
    */
   static void campfire(Path file, int cases) throws IOException {
      var all = new ArrayList<RecipeHolder<?>>();
      for (var entry : CraftOracle.parsed().entrySet()) {
         if (entry.getValue() instanceof CampfireCookingRecipe recipe) {
            all.add(new RecipeHolder<Recipe<?>>(ResourceKey.create(Registries.RECIPE, entry.getKey()), recipe));
         }
      }
      var world = CraftOracle.world(all);
      try (var w = new PrintWriter(Files.newBufferedWriter(file, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) roasting(w, world, all, new Random(n * 5821L + 31));
      }
      System.out.println("рецептов костра: " + all.size());
   }

   private static void roasting(PrintWriter w, CraftOracle.CraftLevel world, List<RecipeHolder<?>> all, Random r) {
      world.mockRandom = net.minecraft.util.RandomSource.create(r.nextLong());
      BlockState state = Blocks.CAMPFIRE.defaultBlockState();
      var fire = new CampfireBlockEntity(AT, state);
      fire.setLevel(world);
      var check = RecipeManager.createCheck(RecipeType.CAMPFIRE_COOKING);
      var line = new StringBuilder();
      int actions = 3 + r.nextInt(14);
      for (int step = 0; step < actions; step++) {
         world.dropped = new ArrayList<>();
         if (r.nextInt(5) < 2) {
            ItemStack food = food(r, all);
            line.append("p ").append(CraftOracle.text(food));
            fire.placeFood(world, null, food);
         } else {
            boolean lit = r.nextInt(4) != 0;
            int ticks = r.nextInt(3) == 0 ? 1 + r.nextInt(3) : 1 + r.nextInt(400);
            line.append("t ").append(lit ? 1 : 0).append(' ').append(ticks);
            for (int i = 0; i < ticks; i++) {
               if (lit) CampfireBlockEntity.cookTick(world, AT, state, fire, check);
               else CampfireBlockEntity.cooldownTick(world, AT, state, fire);
            }
         }
         line.append(" :");
         for (ItemStack item : fire.getItems()) line.append(' ').append(CraftOracle.text(item));
         for (int value : ints(fire, "cookingProgress")) line.append(' ').append(value);
         for (int value : ints(fire, "cookingTime")) line.append(' ').append(value);
         for (ItemStack item : world.dropped) line.append(' ').append(CraftOracle.text(item));
         line.append(" ;");
      }
      w.println(line);
   }

   /** Еда: чаще та, что жарится, иногда посторонняя вещь или именованная. */
   @SuppressWarnings("deprecation")
   private static ItemStack food(Random r, List<RecipeHolder<?>> all) {
      if (r.nextInt(8) == 0) return stack(r, CraftOracle.any(r, List.of(OTHER)));
      var recipe = (SingleItemRecipe) CraftOracle.any(r, all).value();
      var made = new ItemStack(CraftOracle.any(r, recipe.input().items().toList()).value());
      made.setCount(1 + r.nextInt(Math.min(made.getMaxStackSize(), 5)));
      if (r.nextInt(10) == 0) CraftOracle.name(made);
      return made;
   }

   private static int[] ints(CampfireBlockEntity fire, String name) {
      try {
         var field = CampfireBlockEntity.class.getDeclaredField(name);
         field.setAccessible(true);
         return (int[]) field.get(fire);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   private static BlockState block(int kind) {
      return (kind == 0 ? Blocks.FURNACE : kind == 1 ? Blocks.BLAST_FURNACE : Blocks.SMOKER).defaultBlockState();
   }

   private static AbstractFurnaceBlockEntity entity(int kind, BlockState state) {
      AbstractFurnaceBlockEntity made = kind == 0 ? new FurnaceBlockEntity(AT, state)
            : kind == 1 ? new BlastFurnaceBlockEntity(AT, state) : new SmokerBlockEntity(AT, state);
      made.setLevel(level);
      return made;
   }

   private static java.lang.reflect.Field field(String name) {
      try {
         var field = AbstractFurnaceBlockEntity.class.getDeclaredField(name);
         field.setAccessible(true);
         return field;
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   private static int get(Object owner, String name) {
      try {
         return field(name).getInt(owner);
      } catch (IllegalAccessException e) {
         throw new IllegalStateException(e);
      }
   }

   private static void set(Object owner, String name, int value) {
      try {
         field(name).setInt(owner, value);
      } catch (IllegalAccessException e) {
         throw new IllegalStateException(e);
      }
   }

   private static final String[] FUEL = {
      "coal", "charcoal", "lava_bucket", "coal_block", "stick", "oak_planks", "oak_log", "bamboo", "blaze_rod", "bucket", "oak_slab",
      "white_carpet", "crafting_table", "oak_sign", "oak_boat"
   };
   private static final String[] OTHER = {"dirt", "egg", "water_bucket", "apple", "crimson_planks", "iron_ingot"};

   private static ItemStack stack(Random r, String name) {
      var made = new ItemStack(CraftOracle.named(name));
      int max = made.getMaxStackSize();
      made.setCount(r.nextInt(5) == 0 ? max : 1 + r.nextInt(Math.min(max, r.nextBoolean() ? 3 : 20)));
      return made;
   }

   @SuppressWarnings("deprecation")
   private static SingleItemRecipe recipe(Random r, int kind) {
      return (SingleItemRecipe) CraftOracle.any(r, RECIPES.get(kind)).value();
   }

   /** Сырье: чаще для этой печи, иногда чужое, мокрая губка или мусор. */
   @SuppressWarnings("deprecation")
   private static ItemStack input(Random r, int kind) {
      int pick = r.nextInt(16);
      if (pick == 0) return ItemStack.EMPTY;
      if (pick == 1) return stack(r, CraftOracle.any(r, List.of(OTHER)));
      if (pick == 2) return stack(r, "wet_sponge");
      Ingredient ingredient = recipe(r, pick == 3 ? r.nextInt(3) : kind).input();
      var made = new ItemStack(CraftOracle.any(r, ingredient.items().toList()).value());
      made.setCount(1 + r.nextInt(Math.min(made.getMaxStackSize(), r.nextInt(6) == 0 ? 64 : 4)));
      if (r.nextInt(10) == 0) CraftOracle.name(made);
      return made;
   }

   private static ItemStack fuel(Random r) {
      int pick = r.nextInt(10);
      if (pick == 0) return ItemStack.EMPTY;
      if (pick == 1) return stack(r, CraftOracle.any(r, List.of(OTHER)));
      var made = stack(r, CraftOracle.any(r, List.of(FUEL)));
      if (r.nextInt(3) == 0) made.setCount(1);
      return made;
   }

   /** Итог: пустой, подходящий под сырье (в том числе почти полный) или посторонний. */
   private static ItemStack result(Random r, int kind, ItemStack input) {
      int pick = r.nextInt(8);
      if (pick < 4) return ItemStack.EMPTY;
      if (pick == 7) return stack(r, CraftOracle.any(r, List.of(OTHER)));
      for (var holder : RECIPES.get(kind)) {
         var recipe = (AbstractCookingRecipe) holder.value();
         if (recipe.input().test(input)) {
            var made = recipe.assemble(new net.minecraft.world.item.crafting.SingleRecipeInput(input));
            int max = made.getMaxStackSize();
            made.setCount(Math.max(1, max - r.nextInt(3)));
            return made;
         }
      }
      return ItemStack.EMPTY;
   }

   private static String state(AbstractFurnaceBlockEntity entity) {
      var out = new StringBuilder();
      for (int i = 0; i < 3; i++) out.append(CraftOracle.text(entity.getItem(i))).append(' ');
      out.append(get(entity, "cookingTimer")).append(' ').append(get(entity, "cookingTotalTime")).append(' ')
            .append(get(entity, "litTimeRemaining")).append(' ').append(get(entity, "litTotalTime")).append(' ')
            .append(level.getBlockState(AT).getValue(AbstractFurnaceBlock.LIT) ? 1 : 0);
      try {
         @SuppressWarnings("unchecked")
         var used = (Map<ResourceKey<Recipe<?>>, Integer>) field("recipesUsed").get(entity);
         var sorted = new TreeMap<String, Integer>();
         used.forEach((key, count) -> sorted.put(key.identifier().getPath(), count));
         sorted.forEach((name, count) -> out.append(' ').append(name).append(':').append(count));
      } catch (IllegalAccessException e) {
         throw new IllegalStateException(e);
      }
      return out.toString();
   }

   private static int total(Random r, int kind) {
      return r.nextInt(8) == 0 ? 0 : kind == 0 ? 200 : 100;
   }

   private static void ticking(PrintWriter w, Random r) {
      int kind = r.nextInt(3);
      var entity = entity(kind, block(kind));
      var input = input(r, kind);
      var fuel = fuel(r);
      // слоты заполняются напрямую, чтобы счетчики не сбросились
      try {
         var items = AbstractFurnaceBlockEntity.class.getDeclaredField("items");
         items.setAccessible(true);
         @SuppressWarnings("unchecked")
         var list = (net.minecraft.core.NonNullList<ItemStack>) items.get(entity);
         list.set(0, input);
         list.set(1, fuel);
         list.set(2, result(r, kind, input));
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
      int total = total(r, kind);
      set(entity, "cookingTotalTime", total);
      set(entity, "cookingTimer", total > 0 && r.nextBoolean() ? r.nextInt(total) : 0);
      int lit = r.nextInt(3) == 0 ? 1 + r.nextInt(r.nextBoolean() ? 5 : 400) : 0;
      set(entity, "litTimeRemaining", lit);
      set(entity, "litTotalTime", lit > 0 ? lit + r.nextInt(100) : 0);
      level.blocks = new java.util.HashMap<>();
      level.blocks.put(AT, block(kind).setValue(AbstractFurnaceBlock.LIT, lit > 0));
      var line = new StringBuilder().append(kind).append(" | ").append(state(entity)).append(" |");
      for (int op = 4 + r.nextInt(8); op > 0; op--) {
         if (r.nextInt(5) < 3) {
            int ticks = r.nextInt(4) == 0 ? 1 + r.nextInt(3) : r.nextInt(8) == 0 ? 1 + r.nextInt(1800) : 1 + r.nextInt(220);
            for (int i = 0; i < ticks; i++) {
               AbstractFurnaceBlockEntity.serverTick(level, AT, level.getBlockState(AT), entity);
            }
            line.append(" t ").append(ticks);
         } else {
            int slot = r.nextInt(3);
            ItemStack put;
            if (slot == 0) {
               var now = entity.getItem(0);
               put = !now.isEmpty() && r.nextInt(3) == 0 ? now.copyWithCount(1 + r.nextInt(now.getMaxStackSize())) : input(r, kind);
            } else if (slot == 1) {
               put = fuel(r);
            } else {
               put = result(r, kind, entity.getItem(0));
            }
            line.append(" s ").append(slot).append(' ').append(CraftOracle.text(put));
            entity.setItem(slot, put);
         }
         line.append(" : ").append(state(entity)).append(" ;");
      }
      w.print(line.append('\n'));
   }

   private static ItemStack pocket(Random r, int kind) {
      return switch (r.nextInt(6)) {
         case 0, 1 -> input(r, kind);
         case 2, 3 -> fuel(r);
         case 4 -> stack(r, CraftOracle.any(r, List.of("bucket", "water_bucket", "coal", "wet_sponge", "iron_ingot", "glass")));
         default -> stack(r, CraftOracle.any(r, List.of(OTHER)));
      };
   }

   private static void menu(PrintWriter w, int n, Random r) {
      int kind = r.nextInt(3);
      var entity = entity(kind, block(kind));
      var player = MenuOracle.clicker();
      player.enter(level);
      player.creative = r.nextInt(4) == 0;
      int selected = r.nextInt(9);
      player.inventory.setSelectedSlot(selected);
      var data = new SimpleContainerData(4);
      AbstractContainerMenu menu = kind == 0 ? new FurnaceMenu(1, player.inventory, entity, data)
            : kind == 1 ? new BlastFurnaceMenu(1, player.inventory, entity, data) : new SmokerMenu(1, player.inventory, entity, data);
      int size = menu.slots.size();
      int density = 1 + r.nextInt(8);
      for (int i = 3; i < 39; i++) {
         if (r.nextInt(9) < density) menu.getSlot(i).set(pocket(r, kind));
      }
      var input = input(r, kind);
      if (r.nextInt(3) > 0) menu.getSlot(0).set(input);
      if (r.nextInt(2) == 0) menu.getSlot(1).set(r.nextInt(5) == 0 ? new ItemStack(CraftOracle.named("bucket")) : fuel(r));
      menu.getSlot(2).set(result(r, kind, input));
      if (r.nextInt(3) == 0) player.inventory.setItem(40, pocket(r, kind));
      if (r.nextInt(3) == 0) menu.setCarried(pocket(r, kind));
      set(entity, "cookingTotalTime", kind == 0 ? 200 : 100);
      set(entity, "cookingTimer", 1 + r.nextInt(90));

      List<String> state = new ArrayList<>();
      for (int i = 0; i < size; i++) state.add(CraftOracle.text(menu.getSlot(i).getItem()));
      String offhand = CraftOracle.text(player.inventory.getItem(40));
      String carried = CraftOracle.text(menu.getCarried());
      String times = get(entity, "cookingTimer") + "/" + get(entity, "cookingTotalTime");
      var line = new StringBuilder();
      line.append(n).append(' ').append(kind).append(' ').append(player.creative ? 1 : 0).append(' ').append(selected).append(' ')
            .append(times).append(" |");
      for (int i = 0; i < size; i++) {
         if (!state.get(i).equals("-")) line.append(' ').append(i).append('=').append(state.get(i));
      }
      line.append(" o=").append(offhand).append(" c=").append(carried).append(" |");

      List<int[]> clicks = new ArrayList<>();
      int total = 8 + r.nextInt(16);
      while (clicks.size() < total) CraftOracle.clicks(r, size, 3, clicks);
      for (int[] click : clicks) {
         player.dropped.clear();
         menu.clicked(click[0], click[1], ContainerInput.values()[click[2]], player);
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
         String now = get(entity, "cookingTimer") + "/" + get(entity, "cookingTotalTime");
         if (!now.equals(times)) line.append(" p=").append(now);
         times = now;
         line.append(" ;");
      }
      w.print(line.append('\n'));
   }
}
