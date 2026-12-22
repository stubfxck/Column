import io.netty.buffer.Unpooled;
import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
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
import net.minecraft.world.SimpleContainer;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.storage.WorldData;
import net.minecraft.world.level.storage.loot.LootContext;
import net.minecraft.world.level.storage.loot.LootParams;
import net.minecraft.world.level.storage.loot.LootTable;
import net.minecraft.world.level.storage.loot.parameters.LootContextParamSets;

/**
 * Наполнение сундуков и раздатчиков по таблицам добычи кодом ванили. Случай это таблица, зерно и
 * занятые заранее слоты, результат это содержимое с компонентами в сетевом виде и в NBT.
 * Позиции в мире у случая нет, поэтому условие `location_check` ложно, а карты кладов не строятся.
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
         for (var folder : List.of("loot_table/chests", "loot_table/dispensers")) {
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
      Field theUnsafe = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
      theUnsafe.setAccessible(true);
      var unsafe = (sun.misc.Unsafe) theUnsafe.get(null);
      var level = (ServerLevel) unsafe.allocateInstance(ServerLevel.class);
      var server = unsafe.allocateInstance(net.minecraft.server.dedicated.DedicatedServer.class);
      WorldData data = (WorldData) Proxy.newProxyInstance(LootOracle.class.getClassLoader(), new Class<?>[] {WorldData.class},
         (proxy, method, args) -> method.getName().equals("enabledFeatures") ? FeatureFlags.VANILLA_SET : null);
      set(unsafe, level, net.minecraft.world.level.Level.class, "registryAccess", registries);
      set(unsafe, level, ServerLevel.class, "server", server);
      set(unsafe, server, net.minecraft.server.MinecraftServer.class, "worldData", data);
      return level;
   }

   @SuppressWarnings("deprecation")
   private static void set(sun.misc.Unsafe unsafe, Object target, Class<?> owner, String name, Object value) throws Exception {
      unsafe.putObject(target, unsafe.objectFieldOffset(owner.getDeclaredField(name)), value);
   }
}
