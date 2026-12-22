import io.netty.buffer.Unpooled;
import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.PrintWriter;
import java.io.Reader;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.TreeMap;
import net.minecraft.core.BlockPos;
import net.minecraft.core.MappedRegistry;
import net.minecraft.core.RegistrationInfo;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponentPatch;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.nbt.NbtIo;
import net.minecraft.nbt.NbtOps;
import net.minecraft.nbt.Tag;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.RegistryOps;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.util.RandomSource;
import net.minecraft.util.context.ContextMap;
import net.minecraft.world.RandomSequence;
import net.minecraft.world.SimpleContainer;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.levelgen.XoroshiroRandomSource;
import net.minecraft.world.level.storage.loot.parameters.LootContextParams;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.storage.WorldData;
import net.minecraft.world.level.storage.loot.LootContext;
import net.minecraft.world.level.storage.loot.LootParams;
import net.minecraft.world.level.storage.loot.LootTable;
import net.minecraft.world.level.storage.loot.parameters.LootContextParamSets;

/**
 * Таблицы добычи кодом ванили. Для сундуков и раздатчиков случай это таблица, зерно и занятые
 * заранее слоты, результат это содержимое с компонентами в сетевом виде и в NBT; позиции в мире у
 * такого случая нет, поэтому условие `location_check` ложно, а карты кладов не строятся. Для блоков
 * (`block_loot.txt`) случай это состояние, зерно, соседи сверху и снизу и чем ломали: `-` это сам мир,
 * `hand` игрок с пустой рукой, иначе предмет с зачарованиями. `mining_speed.txt` это скорость
 * инструментов по блокам и подходит ли инструмент для добычи.
 */
final class LootOracle {
   static void run(Path out, int seeds) throws Exception {
      RegistryAccess.Frozen registries = StructureOracle.registries();
      // Компоненты предметов по умолчанию ссылаются на записи тех же реестров, что и таблицы, как в
      // игре: иначе инструмент рога по умолчанию не равен самому себе.
      BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(registries).forEach(net.minecraft.core.component.DataComponentInitializers.PendingComponents::apply);
      var tables = new MappedRegistry<LootTable>(Registries.LOOT_TABLE, com.mojang.serialization.Lifecycle.stable());
      Map<String, LootTable> parsed = new TreeMap<>();
      var ops = RegistryOps.create(com.mojang.serialization.JsonOps.INSTANCE, registries);
      // Таблицы ссылаются друг на друга только из сундуков и раздатчиков на них же.
      var pack = net.minecraft.server.packs.repository.ServerPacksSource.createVanillaPackSource();
      try (var resources = new net.minecraft.server.packs.resources.MultiPackResourceManager(net.minecraft.server.packs.PackType.SERVER_DATA, List.of(pack))) {
         for (var folder : List.of("loot_table/chests", "loot_table/dispensers", "loot_table/blocks")) {
            for (var entry : resources.listResources(folder, id -> id.getPath().endsWith(".json")).entrySet()) {
               String path = entry.getKey().getPath();
               String name = path.substring("loot_table/".length(), path.length() - ".json".length());
               try (Reader reader = entry.getValue().openAsReader()) {
                  var json = com.google.gson.JsonParser.parseReader(reader);
                  parsed.put("minecraft:" + name, LootTable.DIRECT_CODEC.parse(ops, json).getOrThrow());
               }
            }
         }
      }
      parsed.forEach((name, table) -> tables.register(ResourceKey.create(Registries.LOOT_TABLE, Identifier.parse(name)), table, RegistrationInfo.BUILT_IN));
      var resolver = new RegistryAccess.ImmutableRegistryAccess(List.of(tables.freeze()));

      ServerLevel level = level(registries);
      var params = new LootParams(level, new ContextMap.Builder().create(LootContextParamSets.EMPTY), Map.of(), 0.0F);
      Constructor<LootContext> context = LootContext.class.getDeclaredConstructor(LootParams.class, RandomSource.class, net.minecraft.core.HolderGetter.Provider.class);
      context.setAccessible(true);
      Method items = method("getRandomItems", LootContext.class);
      Method slots = method("getAvailableSlots", net.minecraft.world.Container.class, RandomSource.class);
      Method split = method("shuffleAndSplitItems", it.unimi.dsi.fastutil.objects.ObjectArrayList.class, int.class, RandomSource.class);

      var random = new Random(26_2);
      try (var writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
         for (var entry : parsed.entrySet()) {
            if (entry.getKey().startsWith("minecraft:blocks/")) continue;
            int size = entry.getKey().startsWith("minecraft:dispensers/") || entry.getKey().contains("/trial_chambers/dispensers/") ? 9 : 27;
            for (int i = 0; i < seeds; i++) {
               long seed = random.nextLong() | 1;
               var container = new SimpleContainer(size);
               StringBuilder line = new StringBuilder(entry.getKey()).append(' ').append(seed).append(' ').append(size).append(' ');
               // каждый восьмой случай с уже занятыми слотами
               StringBuilder taken = new StringBuilder("-");
               if (i % 8 == 7) {
                  taken.setLength(0);
                  for (int slot = 0; slot < size; slot++) {
                     if (random.nextInt(3) == 0) {
                        container.setItem(slot, new ItemStack(Items.STONE));
                        taken.append(taken.length() == 0 ? "" : ",").append(slot);
                     }
                  }
                  if (taken.length() == 0) taken.append('-');
               }
               line.append(taken);
               fill(entry.getValue(), context.newInstance(params, RandomSource.create(seed), resolver), container, items, slots, split);
               for (int slot = 0; slot < size; slot++) {
                  ItemStack stack = container.getItem(slot);
                  if (stack.isEmpty() || stack.is(Items.STONE) && taken.toString().matches("(.*,)?" + slot + "(,.*)?")) continue;
                  line.append(' ').append(slot).append(':').append(BuiltInRegistries.ITEM.getKey(stack.getItem())).append(':').append(stack.getCount())
                     .append(':').append(wire(stack, registries)).append(':').append(saved(stack, registries));
               }
               writer.println(line);
            }
         }
      }
      System.out.println("таблиц добычи: " + parsed.size());
      blocks(out.resolveSibling("block_loot.txt"), registries, resolver, parsed, context, items);
      speeds(out.resolveSibling("mining_speed.txt"));
   }

   /** Состояний на блок в эталоне, не больше. */
   private static final int STATES = 12;

   private static void blocks(Path out, RegistryAccess registries, RegistryAccess resolver, Map<String, LootTable> parsed, Constructor<LootContext> context, Method items)
         throws Exception {
      BlockLevel level = blockLevel(registries);
      // условию нужен только сам факт, что ломал кто-то
      var breaker = (net.minecraft.world.entity.decoration.ArmorStand) unsafe().allocateInstance(net.minecraft.world.entity.decoration.ArmorStand.class);
      var random = new Random(776);
      BlockPos pos = new BlockPos(0, 64, 0);
      int cases = 0;
      try (var writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
         for (var block : BuiltInRegistries.BLOCK) {
            var key = block.getLootTable();
            if (key.isEmpty()) continue;
            LootTable table = parsed.get(key.get().identifier().toString());
            if (table == null) continue;
            var states = block.getStateDefinition().getPossibleStates();
            // все состояния, а у больших блоков случайные; не меньше четырех зерен
            int count = Math.max(4, Math.min(STATES, states.size()));
            for (int i = 0; i < count; i++) {
               BlockState state = states.size() <= STATES ? states.get(i % states.size()) : states.get(random.nextInt(states.size()));
               BlockState above = random.nextBoolean() ? states.get(random.nextInt(states.size())) : Blocks.AIR.defaultBlockState();
               BlockState below = random.nextBoolean() ? states.get(random.nextInt(states.size())) : Blocks.AIR.defaultBlockState();
               level.above = above;
               level.below = below;
               level.here = state;
               long seed = random.nextLong();
               String spec = TOOLS[random.nextInt(TOOLS.length)];
               var builder = new LootParams.Builder(level)
                  .withParameter(LootContextParams.ORIGIN, Vec3.atCenterOf(pos))
                  .withParameter(LootContextParams.BLOCK_STATE, state)
                  .withParameter(LootContextParams.TOOL, tool(spec, registries));
               if (!spec.equals("-")) builder.withParameter(LootContextParams.THIS_ENTITY, breaker);
               var params = builder.create(LootContextParamSets.BLOCK);
               @SuppressWarnings("unchecked")
               var stacks = (List<ItemStack>) items.invoke(table, context.newInstance(params, new XoroshiroRandomSource(seed), resolver));
               StringBuilder line = new StringBuilder().append(Block.getId(state)).append(' ').append(seed).append(' ').append(Block.getId(above)).append(' ').append(Block.getId(below)).append(' ').append(spec);
               for (ItemStack stack : stacks) {
                  if (stack.isEmpty()) continue;
                  line.append(' ').append(BuiltInRegistries.ITEM.getKey(stack.getItem())).append(':').append(stack.getCount()).append(':').append(wire(stack, registries));
               }
               writer.println(line);
               cases++;
            }
         }
         // последовательности случайных чисел мира: зерно, имя и первые числа
         for (String name : List.of("minecraft:blocks/wheat", "minecraft:blocks/oak_leaves", "minecraft:blocks/gravel")) {
            for (long seed : new long[] {0L, 12345L, -7_000_000_000L}) {
               var source = new RandomSequence(seed, Identifier.parse(name)).random();
               writer.println("sequence " + seed + " " + name + " " + source.nextInt() + " " + source.nextInt() + " " + source.nextInt());
            }
         }
      }
      System.out.println("случаев добычи блоков: " + cases);
   }

   /** Чем ломают блоки в эталоне добычи. */
   private static final String[] TOOLS = {
      "-", "-", "-", "hand", "shears", "wooden_pickaxe", "iron_pickaxe", "diamond_pickaxe", "diamond_axe", "diamond_shovel", "diamond_hoe",
      "diamond_sword", "shears;silk_touch=1", "diamond_pickaxe;silk_touch=1", "diamond_pickaxe;silk_touch=1", "diamond_axe;silk_touch=1",
      "diamond_pickaxe;fortune=1", "diamond_pickaxe;fortune=2", "diamond_pickaxe;fortune=3", "diamond_hoe;fortune=3", "diamond_shovel;fortune=2",
   };

   private static ItemStack tool(String spec, RegistryAccess registries) {
      if (spec.equals("-") || spec.equals("hand")) return ItemStack.EMPTY;
      String[] parts = spec.split(";");
      var stack = new ItemStack(BuiltInRegistries.ITEM.getValue(Identifier.withDefaultNamespace(parts[0])));
      for (int i = 1; i < parts.length; i++) {
         String[] enchantment = parts[i].split("=");
         var key = ResourceKey.create(Registries.ENCHANTMENT, Identifier.withDefaultNamespace(enchantment[0]));
         stack.enchant(registries.lookupOrThrow(Registries.ENCHANTMENT).getOrThrow(key), Integer.parseInt(enchantment[1]));
      }
      return stack;
   }

   /** Скорость ломания и пригодность инструмента: перечислены блоки, отличающиеся от руки. */
   private static void speeds(Path out) throws IOException {
      try (var writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
         for (var item : BuiltInRegistries.ITEM) {
            var stack = new ItemStack(item);
            if (!stack.has(net.minecraft.core.component.DataComponents.TOOL)) continue;
            StringBuilder line = new StringBuilder(BuiltInRegistries.ITEM.getKey(item).toString());
            for (var block : BuiltInRegistries.BLOCK) {
               var state = block.defaultBlockState();
               float speed = stack.getDestroySpeed(state);
               boolean correct = stack.isCorrectToolForDrops(state);
               if (speed != 1.0F || correct) line.append(' ').append(BuiltInRegistries.BLOCK.getKey(block)).append(',').append(speed).append(',').append(correct ? 1 : 0);
            }
            writer.println(line);
         }
      }
   }

   /** Уровень, где есть только разрушенный блок и его соседи сверху и снизу. */
   static final class BlockLevel extends ServerLevel {
      BlockState here;
      BlockState above;
      BlockState below;

      private BlockLevel() {
         super(null, null, null, null, null, null, false, 0L, null, false);
      }

      @Override
      public BlockState getBlockState(BlockPos pos) {
         return pos.getY() == 65 ? above : pos.getY() == 63 ? below : here;
      }

      @Override
      public net.minecraft.world.level.block.entity.BlockEntity getBlockEntity(BlockPos pos) {
         return null;
      }

      @Override
      public boolean isLoaded(BlockPos pos) {
         return true;
      }
   }

   private static BlockLevel blockLevel(RegistryAccess registries) throws Exception {
      sun.misc.Unsafe unsafe = unsafe();
      var level = (BlockLevel) unsafe.allocateInstance(BlockLevel.class);
      furnish(unsafe, level, registries);
      return level;
   }

   private static sun.misc.Unsafe unsafe() throws Exception {
      Field theUnsafe = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
      theUnsafe.setAccessible(true);
      return (sun.misc.Unsafe) theUnsafe.get(null);
   }

   /** Тело `LootTable.fill` с уже готовым контекстом: сервер ему для этого не нужен. */
   @SuppressWarnings("unchecked")
   private static void fill(LootTable table, LootContext context, SimpleContainer container, Method items, Method slots, Method split) throws Exception {
      var stacks = (it.unimi.dsi.fastutil.objects.ObjectArrayList<ItemStack>) items.invoke(table, context);
      RandomSource random = context.getRandom();
      var available = (List<Integer>) slots.invoke(table, container, random);
      split.invoke(table, stacks, available.size(), random);
      for (ItemStack stack : stacks) {
         if (available.isEmpty()) return;
         container.setItem(available.remove(available.size() - 1), stack);
      }
   }

   private static Method method(String name, Class<?>... args) throws NoSuchMethodException {
      Method m = LootTable.class.getDeclaredMethod(name, args);
      m.setAccessible(true);
      return m;
   }

   private static String wire(ItemStack stack, RegistryAccess registries) {
      var buf = new RegistryFriendlyByteBuf(Unpooled.buffer(), registries);
      DataComponentPatch.STREAM_CODEC.encode(buf, stack.getComponentsPatch());
      byte[] bytes = new byte[buf.readableBytes()];
      buf.readBytes(bytes);
      return HexFormat.of().formatHex(bytes);
   }

   private static String saved(ItemStack stack, RegistryAccess registries) throws Exception {
      Tag tag = DataComponentPatch.CODEC.encodeStart(registries.createSerializationContext(NbtOps.INSTANCE), stack.getComponentsPatch()).getOrThrow();
      var bytes = new ByteArrayOutputStream();
      NbtIo.writeAnyTag(tag, new DataOutputStream(bytes));
      return HexFormat.of().formatHex(bytes.toByteArray());
   }

   /** Уровень, у которого есть только реестры и набор включенных возможностей. */
   private static ServerLevel level(RegistryAccess registries) throws Exception {
      sun.misc.Unsafe unsafe = unsafe();
      var level = (ServerLevel) unsafe.allocateInstance(ServerLevel.class);
      furnish(unsafe, level, registries);
      return level;
   }

   private static void furnish(sun.misc.Unsafe unsafe, ServerLevel level, RegistryAccess registries) throws Exception {
      var server = unsafe.allocateInstance(net.minecraft.server.dedicated.DedicatedServer.class);
      WorldData data = (WorldData) Proxy.newProxyInstance(LootOracle.class.getClassLoader(), new Class<?>[] {WorldData.class},
         (proxy, method, args) -> method.getName().equals("enabledFeatures") ? FeatureFlags.VANILLA_SET : null);
      set(unsafe, level, net.minecraft.world.level.Level.class, "registryAccess", registries);
      set(unsafe, level, ServerLevel.class, "server", server);
      set(unsafe, server, net.minecraft.server.MinecraftServer.class, "worldData", data);
   }

   @SuppressWarnings("deprecation")
   private static void set(sun.misc.Unsafe unsafe, Object target, Class<?> owner, String name, Object value) throws Exception {
      unsafe.putObject(target, unsafe.objectFieldOffset(owner.getDeclaredField(name)), value);
   }
}
