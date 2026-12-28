import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.Random;
import java.util.TreeMap;
import net.minecraft.core.Holder;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponentInitializers;
import net.minecraft.core.component.DataComponents;
import net.minecraft.world.item.alchemy.PotionContents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.network.chat.Component;
import net.minecraft.resources.FileToIdConverter;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.RegistryOps;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.server.packs.resources.SimpleJsonResourceReloadListener;
import net.minecraft.world.Container;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.ContainerInput;
import net.minecraft.world.inventory.CraftingContainer;
import net.minecraft.world.inventory.CraftingMenu;
import net.minecraft.world.inventory.InventoryMenu;
import net.minecraft.world.inventory.ResultContainer;
import net.minecraft.world.item.BundleItem;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.DyedItemColor;
import net.minecraft.world.item.crafting.CraftingInput;
import net.minecraft.world.item.crafting.CraftingRecipe;
import net.minecraft.world.item.crafting.DyeRecipe;
import net.minecraft.world.item.crafting.Ingredient;
import net.minecraft.world.item.crafting.Recipe;
import net.minecraft.world.item.crafting.RecipeHolder;
import net.minecraft.world.item.crafting.RecipeManager;
import net.minecraft.world.item.crafting.RecipeMap;
import net.minecraft.world.item.crafting.RecipeType;
import net.minecraft.world.item.crafting.RepairItemRecipe;
import net.minecraft.world.item.crafting.ShapedRecipe;
import it.unimi.dsi.fastutil.ints.IntArrayList;
import net.minecraft.world.item.component.FireworkExplosion;
import net.minecraft.world.item.crafting.FireworkRocketRecipe;
import net.minecraft.world.item.crafting.FireworkStarFadeRecipe;
import net.minecraft.world.item.crafting.FireworkStarRecipe;
import net.minecraft.world.item.crafting.ShapedRecipePattern;
import net.minecraft.world.item.crafting.ShapelessRecipe;
import net.minecraft.world.item.crafting.TransmuteRecipe;
import net.minecraft.world.item.enchantment.Enchantments;

/**
 * Крафт кодом ванили. `crafting.txt`: случай это сетка, итог и остатки в клетках. `craft_menus.txt`:
 * щелчки по верстаку и по инвентарю игрока (сетка 2x2, доспехи, вторая рука) с тем, что изменилось
 * после каждого. Рецепты берутся из ванильного датапака, но только тех видов, что есть у сервера.
 */
final class CraftOracle {
   private static final List<RecipeHolder<?>> ALL = new ArrayList<>();
   private static final List<ShapedRecipe> SHAPED = new ArrayList<>();
   private static final List<ShapelessRecipe> SHAPELESS = new ArrayList<>();
   private static final List<TransmuteRecipe> TRANSMUTE = new ArrayList<>();
   private static final List<DyeRecipe> DYE = new ArrayList<>();
   static RegistryAccess registries;
   private static CraftLevel level;

   /** Мир с рецептами и топливом: ими пользуются слот итога верстака и печи. */
   static final class CraftLevel extends ClickOracle.MockLevel {
      RecipeManager recipes;
      net.minecraft.world.level.block.entity.FuelValues fuel;
      private net.minecraft.world.item.alchemy.PotionBrewing brewing;

      /** Сколько раз стойка сообщила о готовой варке. */
      int events;

      @Override
      public void levelEvent(net.minecraft.world.entity.Entity source, int type, net.minecraft.core.BlockPos pos, int data) {
         if (type == 1035) events++;
      }

      /** Ткацкому станку: узоры из реестра. */
      @Override
      public RegistryAccess registryAccess() {
         return CraftOracle.registries;
      }

      /** Варочной стойке: что годится в ингредиенты. */
      @Override
      public net.minecraft.world.item.alchemy.PotionBrewing potionBrewing() {
         if (brewing == null) {
            brewing = net.minecraft.world.item.alchemy.PotionBrewing.bootstrap(net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS);
         }
         return brewing;
      }

      @Override
      public RecipeManager recipeAccess() {
         return recipes;
      }

      @Override
      public net.minecraft.world.level.block.entity.FuelValues fuelValues() {
         return fuel;
      }

      /** Что упало с костра: сюда складываются появившиеся предметы. */
      List<ItemStack> dropped;

      @Override
      public boolean addFreshEntity(net.minecraft.world.entity.Entity entity) {
         if (dropped != null && entity instanceof net.minecraft.world.entity.item.ItemEntity item) dropped.add(item.getItem().copy());
         return true;
      }

      /** Печь сообщает об изменении компараторам, которых тут нет. */
      @Override
      public void blockEntityChanged(net.minecraft.core.BlockPos pos) {
      }

      @Override
      public void updateNeighbourForOutputSignal(net.minecraft.core.BlockPos pos, net.minecraft.world.level.block.Block block) {
      }
   }

   /** Верстак без мира: итог считается здесь же, как в `slotChangedCraftingGrid`. */
   private static final class Table extends CraftingMenu {
      Table(MenuOracle.Clicker player) {
         super(1, player.inventory);
      }

      @Override
      public void slotsChanged(Container container) {
         update(this.craftSlots, this.resultSlots);
      }
   }

   private static final class Own extends InventoryMenu {
      Own(MenuOracle.Clicker player) {
         super(player.inventory, true, player);
      }

      @Override
      public void slotsChanged(Container container) {
         update(this.craftSlots, this.resultSlots);
      }
   }

   private static CraftingRecipe find(CraftingInput input) {
      var found = level.recipes.getRecipeFor(RecipeType.CRAFTING, input, level);
      return found.map(RecipeHolder::value).orElse(null);
   }

   private static void update(CraftingContainer grid, ResultContainer result) {
      CraftingInput input = grid.asCraftInput();
      CraftingRecipe recipe = find(input);
      result.setItem(0, recipe == null ? ItemStack.EMPTY : recipe.assemble(input));
   }

   static void run(Path recipes, Path menus, int cases) throws IOException {
      boot();
      load();
      level = world(ALL);
      // предметы появляются только после запуска реестров
      JUNK = new Item[] {
         Items.OAK_PLANKS, Items.STICK, Items.COBBLESTONE, Items.IRON_INGOT, Items.WHEAT, Items.SUGAR, Items.EGG, Items.BUCKET,
         Items.WATER_BUCKET, Items.MILK_BUCKET, Items.HONEY_BOTTLE, named("red_dye"), named("white_dye"), Items.GOLD_INGOT, Items.BONE_MEAL
      };
      POCKETS = new Item[] {
         Items.OAK_LOG, Items.OAK_PLANKS, Items.STICK, Items.COBBLESTONE, Items.IRON_INGOT, Items.BUCKET, Items.WATER_BUCKET,
         Items.MILK_BUCKET, Items.WHEAT, Items.SUGAR, Items.EGG, named("red_dye"), Items.LEATHER_BOOTS, Items.SHULKER_BOX
      };
      GEAR = new Item[] {
         Items.IRON_HELMET, Items.DIAMOND_CHESTPLATE, Items.IRON_LEGGINGS, Items.LEATHER_BOOTS, Items.CARVED_PUMPKIN, Items.ELYTRA,
         Items.SHIELD, Items.IRON_SWORD
      };
      try (var w = new PrintWriter(Files.newBufferedWriter(recipes, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) craft(w, new Random(n * 7919L + 5));
         // фейерверки отдельным хвостом: случайные сетки выше в их рецепты не попадают
         for (int n = 0; n < cases / 4; n++) fireworks(w, new Random(n * 7151L + 3));
      }
      try (var w = new PrintWriter(Files.newBufferedWriter(menus, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) menu(w, n, new Random(n * 6007L + 11));
      }
      System.out.println("рецептов верстака: " + ALL.size());
   }

   static void boot() {
      OracleWorld.boot();
      var frozen = StructureOracle.registries();
      BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(frozen).forEach(DataComponentInitializers.PendingComponents::apply);
      registries = frozen;
   }

   /** Менеджер рецептов ванили только с теми видами, что есть у сервера. */
   static CraftLevel world(List<RecipeHolder<?>> all) {
      try {
         var field = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
         field.setAccessible(true);
         var unsafe = (sun.misc.Unsafe) field.get(null);
         var made = (CraftLevel) unsafe.allocateInstance(CraftLevel.class);
         made.recipes = new RecipeManager(registries);
         var map = RecipeManager.class.getDeclaredField("recipes");
         map.setAccessible(true);
         map.set(made.recipes, RecipeMap.create(all));
         return made;
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   /** Все рецепты датапака по порядку имен. */
   static TreeMap<Identifier, Recipe<?>> parsed() {
      var parsed = new TreeMap<Identifier, Recipe<?>>();
      try (var resources = new MultiPackResourceManager(PackType.SERVER_DATA, List.of(ServerPacksSource.createVanillaPackSource()))) {
         var ops = RegistryOps.create(com.mojang.serialization.JsonOps.INSTANCE, registries);
         SimpleJsonResourceReloadListener.scanDirectory(resources, FileToIdConverter.json("recipe"), ops, Recipe.CODEC, parsed);
      }
      return parsed;
   }

   private static void load() {
      var parsed = parsed();
      for (var entry : parsed.entrySet()) {
         Recipe<?> recipe = entry.getValue();
         if (recipe instanceof ShapedRecipe r) SHAPED.add(r);
         else if (recipe instanceof ShapelessRecipe r) SHAPELESS.add(r);
         else if (recipe instanceof TransmuteRecipe r) TRANSMUTE.add(r);
         else if (recipe instanceof DyeRecipe r) DYE.add(r);
         else if (!(recipe instanceof RepairItemRecipe || recipe instanceof FireworkRocketRecipe
               || recipe instanceof FireworkStarRecipe || recipe instanceof FireworkStarFadeRecipe)) continue;
         ALL.add(new RecipeHolder<>(ResourceKey.create(Registries.RECIPE, entry.getKey()), recipe));
      }
   }

   private static Object field(Object owner, String name) {
      try {
         var field = owner.getClass().getDeclaredField(name);
         field.setAccessible(true);
         return field.get(owner);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   static <T> T any(Random r, List<T> list) {
      return list.get(r.nextInt(list.size()));
   }

   @SuppressWarnings("deprecation")
   private static ItemStack of(Random r, Ingredient ingredient) {
      var items = ingredient.items().toList();
      return new ItemStack(any(r, items).value());
   }

   private static <T> Holder<T> entry(net.minecraft.resources.ResourceKey<T> key, net.minecraft.resources.ResourceKey<? extends net.minecraft.core.Registry<T>> registry) {
      return registries.lookupOrThrow(registry).getOrThrow(key);
   }

   private static void curse(ItemStack stack, boolean binding) {
      var key = binding ? Enchantments.BINDING_CURSE : Enchantments.VANISHING_CURSE;
      stack.enchant(entry(key, Registries.ENCHANTMENT), 1);
   }

   /** Все чары по порядку реестра. */
   static List<Holder<net.minecraft.world.item.enchantment.Enchantment>> enchantments() {
      var all = registries.lookupOrThrow(Registries.ENCHANTMENT).listElements().toList();
      return List.copyOf(all);
   }

   static void name(ItemStack stack) {
      stack.set(DataComponents.CUSTOM_NAME, Component.literal("a"));
   }

   /** Случайная вещь с износом: для починки и доспехов. */
   private static ItemStack worn(Random r, Item item) {
      var stack = new ItemStack(item);
      if (stack.isDamageableItem() && r.nextBoolean()) stack.setDamageValue(1 + r.nextInt(stack.getMaxDamage() - 1));
      return stack;
   }

   /** Раскладывает в сетку предметы для случайного рецепта; `false`, если он в нее не влез. */
   private static boolean place(Random r, ItemStack[] grid, int width) {
      int kind = r.nextInt(20);
      if (kind < 8) {
         var recipe = any(r, SHAPED);
         var pattern = (ShapedRecipePattern) field(recipe, "pattern");
         if (pattern.width() > width || pattern.height() > width) return false;
         int left = r.nextInt(width - pattern.width() + 1);
         int top = r.nextInt(width - pattern.height() + 1);
         boolean mirrored = r.nextBoolean();
         for (int y = 0; y < pattern.height(); y++) {
            for (int x = 0; x < pattern.width(); x++) {
               var cell = pattern.ingredients().get((mirrored ? pattern.width() - 1 - x : x) + y * pattern.width());
               if (cell.isPresent()) grid[(top + y) * width + left + x] = of(r, cell.get());
            }
         }
         return true;
      }
      List<ItemStack> loose = new ArrayList<>();
      if (kind < 13) {
         @SuppressWarnings("unchecked")
         var parts = (List<Ingredient>) field(any(r, SHAPELESS), "ingredients");
         for (Ingredient part : parts) loose.add(of(r, part));
      } else if (kind < 15) {
         var recipe = any(r, TRANSMUTE);
         var input = of(r, (Ingredient) field(recipe, "input"));
         if (r.nextInt(3) == 0) name(input);
         loose.add(input);
         int materials = r.nextInt(4) == 0 ? 2 + r.nextInt(3) : 1;
         var material = (Ingredient) field(recipe, "material");
         for (int i = 0; i < materials; i++) loose.add(of(r, material));
      } else if (kind < 17) {
         var recipe = any(r, DYE);
         var target = of(r, (Ingredient) field(recipe, "target"));
         if (r.nextBoolean()) target.set(DataComponents.DYED_COLOR, new DyedItemColor(r.nextInt(0x1000000)));
         if (r.nextInt(4) == 0) name(target);
         loose.add(target);
         var dye = (Ingredient) field(recipe, "dye");
         for (int i = r.nextInt(3); i >= 0; i--) loose.add(of(r, dye));
      } else {
         Item[] tools = {Items.IRON_SWORD, Items.WOODEN_PICKAXE, Items.BOW, Items.LEATHER_HELMET, Items.SHIELD};
         Item item = any(r, List.of(tools));
         boolean binding = r.nextBoolean();
         for (int i = 0; i < 2; i++) {
            var tool = worn(r, r.nextInt(8) == 0 ? any(r, List.of(tools)) : item);
            if (r.nextInt(3) == 0) curse(tool, binding);
            if (r.nextInt(4) == 0) name(tool);
            loose.add(tool);
         }
      }
      if (loose.size() > grid.length) return false;
      for (ItemStack stack : loose) {
         int at = r.nextInt(grid.length);
         while (grid[at] != null) at = r.nextInt(grid.length);
         grid[at] = stack;
      }
      return true;
   }

   /** Красители в `Items` лежат набором по цветам. */
   static Item named(String name) {
      return BuiltInRegistries.ITEM.getValue(Identifier.withDefaultNamespace(name));
   }

   private static Item[] JUNK;

   private static ItemStack[] grid(Random r, int width) {
      var grid = new ItemStack[width * width];
      if (r.nextInt(10) < 8) {
         if (!place(r, grid, width)) grid = new ItemStack[width * width];
      } else {
         for (int i = r.nextInt(4); i >= 0; i--) grid[r.nextInt(grid.length)] = new ItemStack(any(r, List.of(JUNK)));
      }
      if (r.nextInt(5) == 0) {
         // порча: убрать, добавить или подменить один предмет
         int at = r.nextInt(grid.length);
         grid[at] = r.nextBoolean() ? null : new ItemStack(any(r, List.of(JUNK)));
      }
      for (int i = 0; i < grid.length; i++) {
         if (grid[i] == null) grid[i] = ItemStack.EMPTY;
         else if (grid[i].getMaxStackSize() > 1 && r.nextInt(3) == 0) grid[i].setCount(1 + r.nextInt(3));
      }
      return grid;
   }

   private static String path(Identifier id) {
      return id.getPath();
   }

   /** `имя,число[,отличия]`: отличия это то, что у стопки не как у нового предмета. */
   /** Одно зелье без своих эффектов, цвета и имени: только такие участвуют в эталонах. */
   private static boolean plain(PotionContents contents) {
      return contents.potion().isPresent() && contents.customColor().isEmpty() && contents.customEffects().isEmpty()
            && contents.customName().isEmpty();
   }

   static String text(ItemStack stack) {
      if (stack.isEmpty()) return "-";
      List<String> extra = new ArrayList<>();
      for (var entry : stack.getComponentsPatch().entrySet()) {
         var type = entry.getKey();
         Optional<?> value = entry.getValue();
         if (value.isEmpty()) {
            extra.add("!" + path(BuiltInRegistries.DATA_COMPONENT_TYPE.getKey(type)));
         } else if (type == DataComponents.DAMAGE) {
            extra.add("d" + value.get());
         } else if (type == DataComponents.FIREWORK_EXPLOSION) {
            extra.add("x" + written(stack.get(DataComponents.FIREWORK_EXPLOSION)));
         } else if (type == DataComponents.FIREWORKS) {
            var fireworks = stack.get(DataComponents.FIREWORKS);
            var stars = fireworks.explosions().stream().map(CraftOracle::written).toList();
            extra.add("f" + fireworks.flightDuration() + ":" + String.join(";", stars));
         } else if (type == DataComponents.DYED_COLOR) {
            extra.add("c" + ((DyedItemColor) value.get()).rgb());
         } else if (type == DataComponents.CUSTOM_NAME) {
            String name = stack.get(DataComponents.CUSTOM_NAME).getString();
            extra.add(name.equals("a") ? "n" : "n" + name.replace(' ', '~'));
         } else if (type == DataComponents.REPAIR_COST) {
            extra.add("r" + value.get());
         } else if (type == DataComponents.STORED_ENCHANTMENTS) {
            for (var e : stack.get(DataComponents.STORED_ENCHANTMENTS).entrySet()) {
               extra.add("k" + path(e.getKey().unwrapKey().orElseThrow().identifier()) + ":" + e.getIntValue());
            }
         } else if (type == DataComponents.BANNER_PATTERNS) {
            // порядок узоров важен, поэтому одним отличием
            var layers = new ArrayList<String>();
            for (var layer : stack.get(DataComponents.BANNER_PATTERNS).layers()) {
               layers.add(path(layer.pattern().unwrapKey().orElseThrow().identifier()) + ":" + layer.color().getName());
            }
            extra.add("b" + String.join(";", layers));
         } else if (type == DataComponents.POTION_CONTENTS && plain((PotionContents) value.get())) {
            extra.add("p" + path(((PotionContents) value.get()).potion().orElseThrow().unwrapKey().orElseThrow().identifier()));
         } else if (type == DataComponents.TRIM) {
            var trim = stack.get(DataComponents.TRIM);
            extra.add("t" + path(trim.material().unwrapKey().orElseThrow().identifier()) + ":"
                  + path(trim.pattern().unwrapKey().orElseThrow().identifier()));
         } else if (type == DataComponents.ENCHANTMENTS) {
            var enchantments = stack.get(DataComponents.ENCHANTMENTS);
            for (var e : enchantments.entrySet()) {
               extra.add("e" + path(e.getKey().unwrapKey().orElseThrow().identifier()) + ":" + e.getIntValue());
            }
         } else if (type == DataComponents.SUSPICIOUS_STEW_EFFECTS) {
            for (var e : stack.get(DataComponents.SUSPICIOUS_STEW_EFFECTS).effects()) {
               extra.add("s" + path(e.effect().unwrapKey().orElseThrow().identifier()) + ":" + e.duration());
            }
         } else {
            extra.add("?" + path(BuiltInRegistries.DATA_COMPONENT_TYPE.getKey(type)));
         }
      }
      extra.sort(null);
      var out = new StringBuilder(path(BuiltInRegistries.ITEM.getKey(stack.getItem()))).append(',').append(stack.getCount());
      for (String part : extra) out.append(',').append(part);
      return out.toString();
   }

   private static void craft(PrintWriter w, Random r) {
      int width = r.nextBoolean() ? 2 : 3;
      write(w, grid(r, width), width);
   }

   private static FireworkExplosion burst(Random r) {
      var colors = new IntArrayList();
      for (int i = r.nextInt(3); i > 0; i--) colors.add(r.nextInt(0x1000000));
      var fade = new IntArrayList();
      for (int i = r.nextInt(2); i > 0; i--) fade.add(r.nextInt(0x1000000));
      var shape = FireworkExplosion.Shape.values()[r.nextInt(5)];
      return new FireworkExplosion(shape, colors, fade, r.nextBoolean(), r.nextBoolean());
   }

   private static ItemStack star(Random r) {
      var star = new ItemStack(Items.FIREWORK_STAR);
      if (r.nextInt(4) != 0) star.set(DataComponents.FIREWORK_EXPLOSION, burst(r));
      return star;
   }

   private static String written(FireworkExplosion e) {
      var join = new java.util.function.Function<it.unimi.dsi.fastutil.ints.IntList, String>() {
         @Override
         public String apply(it.unimi.dsi.fastutil.ints.IntList list) {
            return list.intStream().mapToObj(Integer::toString).collect(java.util.stream.Collectors.joining("+"));
         }
      };
      return e.shape().ordinal() + "." + join.apply(e.colors()) + "." + join.apply(e.fadeColors()) + "."
            + (e.hasTrail() ? 1 : 0) + "." + (e.hasTwinkle() ? 1 : 0);
   }

   /** Ракета, звездочка или угасание с лишним и недостающим. */
   private static void fireworks(PrintWriter w, Random r) {
      int width = r.nextInt(5) == 0 ? 2 : 3;
      List<ItemStack> loose = new ArrayList<>();
      var dyes = BuiltInRegistries.ITEM.stream().filter(i -> BuiltInRegistries.ITEM.getKey(i).getPath().endsWith("_dye")).toList();
      int kind = r.nextInt(3);
      if (kind == 0) {
         if (r.nextInt(8) != 0) loose.add(new ItemStack(Items.PAPER));
         if (r.nextInt(12) == 0) loose.add(new ItemStack(Items.PAPER));
         for (int i = r.nextInt(5); i > 0; i--) loose.add(new ItemStack(Items.GUNPOWDER));
         for (int i = r.nextInt(3); i > 0; i--) loose.add(star(r));
      } else if (kind == 1) {
         if (r.nextInt(8) != 0) loose.add(new ItemStack(Items.GUNPOWDER));
         if (r.nextInt(12) == 0) loose.add(new ItemStack(Items.GUNPOWDER));
         for (int i = r.nextInt(4); i > 0; i--) loose.add(new ItemStack(any(r, dyes)));
         Item[] shapes = {Items.FEATHER, Items.GOLD_NUGGET, Items.FIRE_CHARGE, Items.SKELETON_SKULL, Items.CREEPER_HEAD};
         if (r.nextBoolean()) loose.add(new ItemStack(any(r, List.of(shapes))));
         if (r.nextInt(10) == 0) loose.add(new ItemStack(any(r, List.of(shapes))));
         for (int i = r.nextInt(8) == 0 ? 2 : r.nextInt(2); i > 0; i--) loose.add(new ItemStack(Items.DIAMOND));
         for (int i = r.nextInt(8) == 0 ? 2 : r.nextInt(2); i > 0; i--) loose.add(new ItemStack(Items.GLOWSTONE_DUST));
      } else {
         if (r.nextInt(8) != 0) loose.add(star(r));
         if (r.nextInt(10) == 0) loose.add(star(r));
         for (int i = r.nextInt(4); i > 0; i--) loose.add(new ItemStack(any(r, dyes)));
      }
      if (r.nextInt(10) == 0) loose.add(new ItemStack(Items.STICK));
      var grid = new ItemStack[width * width];
      java.util.Arrays.fill(grid, ItemStack.EMPTY);
      for (int i = 0; i < loose.size() && i < grid.length; i++) {
         int at = r.nextInt(grid.length);
         while (!grid[at].isEmpty()) at = r.nextInt(grid.length);
         grid[at] = loose.get(i);
      }
      write(w, grid, width);
   }

   private static void write(PrintWriter w, ItemStack[] grid, int width) {
      var line = new StringBuilder().append(width).append(" |");
      for (int i = 0; i < grid.length; i++) {
         if (!grid[i].isEmpty()) line.append(' ').append(i).append('=').append(text(grid[i]));
      }
      var positioned = CraftingInput.ofPositioned(width, width, List.of(grid));
      var input = positioned.input();
      var recipe = find(input);
      line.append(" | ").append(recipe == null ? "-" : text(recipe.assemble(input))).append(" |");
      if (recipe != null) {
         var left = recipe.getRemainingItems(input);
         for (int y = 0; y < input.height(); y++) {
            for (int x = 0; x < input.width(); x++) {
               var rest = left.get(x + y * input.width());
               int at = x + positioned.left() + (y + positioned.top()) * width;
               if (!rest.isEmpty()) line.append(' ').append(at).append('=').append(text(rest));
            }
         }
      }
      w.print(line.append('\n'));
   }

   private static Item[] POCKETS;
   private static Item[] GEAR;

   private static ItemStack pocket(Random r) {
      if (r.nextInt(5) == 0) {
         var gear = worn(r, any(r, List.of(GEAR)));
         if (r.nextInt(3) == 0) curse(gear, true);
         return gear;
      }
      var stack = new ItemStack(any(r, List.of(POCKETS)));
      int max = stack.getMaxStackSize();
      stack.setCount(r.nextInt(4) == 0 ? max : 1 + r.nextInt(r.nextBoolean() ? Math.min(max, 4) : max));
      if (r.nextInt(10) == 0) name(stack);
      return stack;
   }

   private static void menu(PrintWriter w, int n, Random r) {
      boolean own = r.nextBoolean();
      var player = MenuOracle.clicker();
      player.enter(level);
      player.creative = r.nextInt(4) == 0;
      int selected = r.nextInt(9);
      player.inventory.setSelectedSlot(selected);
      AbstractContainerMenu menu = own ? new Own(player) : new Table(player);
      int width = own ? 2 : 3;
      int main = own ? 9 : 10;
      int size = menu.slots.size();
      // пустой инвентарь редок, забитый тоже: в нем срабатывают остатки
      int density = 1 + r.nextInt(8);
      for (int i = main; i < main + 36; i++) {
         if (r.nextInt(9) < density) menu.getSlot(i).set(pocket(r));
      }
      if (own) {
         Item[][] armor = {
            {Items.IRON_HELMET, Items.CARVED_PUMPKIN}, {Items.DIAMOND_CHESTPLATE, Items.ELYTRA}, {Items.IRON_LEGGINGS},
            {Items.LEATHER_BOOTS}
         };
         for (int i = 0; i < 4; i++) {
            if (r.nextInt(3) == 0) {
               var piece = worn(r, any(r, List.of(armor[i])));
               if (r.nextInt(3) == 0) curse(piece, true);
               menu.getSlot(5 + i).set(piece);
            }
         }
         if (r.nextInt(3) == 0) menu.getSlot(45).set(pocket(r));
      } else if (r.nextInt(3) == 0) {
         player.inventory.setItem(40, pocket(r));
      }
      var cells = grid(r, width);
      // мешки по щелчку сами собирают предметы, сервер этого еще не умеет
      var made = find(CraftingInput.of(width, width, List.of(cells)));
      boolean bundles = made != null && made.assemble(CraftingInput.of(width, width, List.of(cells))).getItem() instanceof BundleItem;
      for (ItemStack cell : cells) bundles |= cell.getItem() instanceof BundleItem;
      if (bundles) cells = new ItemStack[0];
      for (int i = 0; i < cells.length; i++) {
         if (!cells[i].isEmpty()) menu.getSlot(1 + i).set(cells[i].copy());
      }
      if (r.nextInt(4) == 0) menu.setCarried(pocket(r));

      List<String> state = new ArrayList<>();
      for (int i = 0; i < size; i++) state.add(text(menu.getSlot(i).getItem()));
      String offhand = own ? "-" : text(player.inventory.getItem(40));
      String carried = text(menu.getCarried());
      var line = new StringBuilder();
      line.append(n).append(' ').append(own ? 1 : 0).append(' ').append(player.creative ? 1 : 0).append(' ').append(selected).append(" |");
      for (int i = 0; i < size; i++) {
         if (!state.get(i).equals("-")) line.append(' ').append(i).append('=').append(state.get(i));
      }
      line.append(" o=").append(offhand).append(" c=").append(carried).append(" |");

      List<int[]> clicks = new ArrayList<>();
      int total = 8 + r.nextInt(16);
      while (clicks.size() < total) clicks(r, size, 1 + width * width, clicks);
      for (int[] click : clicks) {
         player.dropped.clear();
         menu.clicked(click[0], click[1], ContainerInput.values()[click[2]], player);
         line.append(' ').append(click[0]).append(' ').append(click[1]).append(' ').append(click[2]).append(':');
         for (int i = 0; i < size; i++) {
            String now = text(menu.getSlot(i).getItem());
            if (!now.equals(state.get(i))) {
               line.append(' ').append(i).append('=').append(now);
               state.set(i, now);
            }
         }
         if (!own) {
            String hand = text(player.inventory.getItem(40));
            if (!hand.equals(offhand)) line.append(" o=").append(hand);
            offhand = hand;
         }
         String held = text(menu.getCarried());
         if (!held.equals(carried)) line.append(" c=").append(held);
         carried = held;
         for (ItemStack stack : player.dropped) line.append(" d=").append(text(stack));
         line.append(" ;");
      }
      w.print(line.append('\n'));
   }

   /** Щелчки с уклоном в итог и сетку. */
   static void clicks(Random r, int slots, int inputs, List<int[]> out) {
      int where = r.nextInt(10);
      int slot = where < 3 ? 0 : where < 6 ? 1 + r.nextInt(inputs - 1) : r.nextInt(slots);
      switch (r.nextInt(12)) {
         case 0, 1, 2, 3 -> out.add(new int[] {r.nextInt(16) == 0 ? -999 : slot, r.nextInt(2), 0});
         case 4, 5 -> out.add(new int[] {slot, r.nextInt(2), 1});
         case 6 -> out.add(new int[] {slot, r.nextInt(4) == 0 ? 40 : r.nextInt(9), 2});
         case 7 -> out.add(new int[] {slot, 2, 3});
         case 8 -> out.add(new int[] {slot, r.nextInt(2), 4});
         case 9 -> {
            out.add(new int[] {slot, 0, 0});
            out.add(new int[] {slot, r.nextInt(2), 6});
         }
         default -> {
            int type = r.nextInt(3);
            out.add(new int[] {slot, r.nextInt(2), 0});
            out.add(new int[] {-999, AbstractContainerMenu.getQuickcraftMask(0, type), 5});
            for (int i = r.nextInt(6); i > 0; i--) {
               int painted = r.nextBoolean() ? 1 + r.nextInt(inputs - 1) : r.nextInt(slots);
               out.add(new int[] {painted, AbstractContainerMenu.getQuickcraftMask(1, type), 5});
            }
            out.add(new int[] {-999, AbstractContainerMenu.getQuickcraftMask(2, type), 5});
         }
      }
   }
}
