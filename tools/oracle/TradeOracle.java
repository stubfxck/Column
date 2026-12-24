import java.io.PrintWriter;
import java.lang.reflect.Constructor;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Comparator;
import java.util.Map;
import java.util.Random;
import net.minecraft.core.HolderSet;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.util.RandomSource;
import net.minecraft.util.Unit;
import net.minecraft.util.context.ContextKeySet;
import net.minecraft.util.context.ContextMap;
import net.minecraft.world.entity.npc.villager.AbstractVillager;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.trading.ItemCost;
import net.minecraft.world.item.trading.MerchantOffer;
import net.minecraft.world.item.trading.MerchantOffers;
import net.minecraft.world.level.storage.loot.LootContext;
import net.minecraft.world.level.storage.loot.LootParams;
import net.minecraft.world.level.storage.loot.parameters.LootContextParams;

/**
 * Наборы сделок кодом ванили. Случай это набор и зерно, результат это сделки по порядку:
 * `плата;вторая плата;товар;покупок до конца запаса;опыт;множитель цены`, где плата это
 * `предмет,число,зелье`, а товар `предмет,число,компоненты в сетевом виде,компоненты в NBT`.
 * Самого торговца здесь нет, поэтому сделки с условием на его край не предлагаются. Картограф не
 * берется: его картам нужен мир с постройками.
 */
final class TradeOracle {
   static void run(Path out, int seeds) throws Exception {
      RegistryAccess.Frozen registries = StructureOracle.registries();
      BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(registries).forEach(net.minecraft.core.component.DataComponentInitializers.PendingComponents::apply);
      ServerLevel level = LootOracle.level(registries);
      var keys = new ContextKeySet.Builder().required(LootContextParams.ADDITIONAL_COST_COMPONENT_ALLOWED).build();
      var map = new ContextMap.Builder().withParameter(LootContextParams.ADDITIONAL_COST_COMPONENT_ALLOWED, Unit.INSTANCE).create(keys);
      var params = new LootParams(level, map, Map.of(), 0.0F);
      Constructor<LootContext> context = LootContext.class.getDeclaredConstructor(LootParams.class, RandomSource.class, net.minecraft.core.HolderGetter.Provider.class);
      context.setAccessible(true);
      Method repeated = method("addOffersFromItemListings");
      Method unique = method("addOffersFromItemListingsWithoutDuplicates");

      var sets = registries.lookupOrThrow(Registries.TRADE_SET).listElements()
         .sorted(Comparator.comparing(holder -> holder.key().identifier().toString()))
         .toList();
      var random = new Random(26_2);
      int cases = 0;
      try (var writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
         for (var holder : sets) {
            String name = holder.key().identifier().toString();
            if (name.startsWith("minecraft:cartographer/")) continue;
            var set = holder.value();
            for (int i = 0; i < seeds; i++) {
               long seed = random.nextLong() | 1;
               LootContext lootContext = context.newInstance(params, RandomSource.create(seed), registries);
               var offers = new MerchantOffers();
               int amount = set.calculateNumberOfTrades(lootContext);
               (set.allowDuplicates() ? repeated : unique).invoke(null, lootContext, offers, set.getTrades(), amount);
               StringBuilder line = new StringBuilder(name).append(' ').append(seed);
               for (MerchantOffer offer : offers) {
                  ItemStack result = offer.getResult();
                  line.append(' ').append(cost(offer.getItemCostA()))
                     .append(';').append(offer.getItemCostB().map(TradeOracle::cost).orElse("-"))
                     .append(';').append(BuiltInRegistries.ITEM.getKey(result.getItem())).append(',').append(result.getCount())
                     .append(',').append(LootOracle.wire(result, registries)).append(',').append(LootOracle.saved(result, registries))
                     .append(';').append(offer.getMaxUses())
                     .append(';').append(offer.getXp())
                     .append(';').append(offer.getPriceMultiplier());
               }
               writer.println(line);
               cases++;
            }
         }
      }
      System.out.println("случаев сделок: " + cases);
   }

   private static Method method(String name) throws NoSuchMethodException {
      Method m = AbstractVillager.class.getDeclaredMethod(name, LootContext.class, MerchantOffers.class, HolderSet.class, int.class);
      m.setAccessible(true);
      return m;
   }

   private static String cost(ItemCost cost) {
      var contents = cost.itemStack().get(DataComponents.POTION_CONTENTS);
      String potion = contents == null ? "-" : contents.potion().map(p -> p.getRegisteredName()).orElse("-");
      return BuiltInRegistries.ITEM.getKey(cost.item().value()) + "," + cost.count() + "," + potion;
   }
}
