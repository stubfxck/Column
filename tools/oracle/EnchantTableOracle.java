import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;

import net.minecraft.core.BlockPos;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.util.RandomSource;
import net.minecraft.world.inventory.ContainerLevelAccess;
import net.minecraft.world.inventory.EnchantmentMenu;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.EnchantingTableBlock;

/** Эталон стола зачарований: настоящее меню ванили над подставным миром с полками. */
final class EnchantTableOracle {
   static void run(Path out, int cases) throws IOException {
      CraftOracle.boot();
      var level = CraftOracle.world(List.of());
      level.mockRandom = RandomSource.create(1);
      List<Item> items = new ArrayList<>();
      for (Item item : BuiltInRegistries.ITEM) {
         if (new ItemStack(item).has(DataComponents.ENCHANTABLE)) items.add(item);
      }
      var holders = CraftOracle.registries.lookupOrThrow(Registries.ENCHANTMENT).asHolderIdMap();
      try (var w = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) {
            var r = new Random(n * 6007L + 29);
            Item item = r.nextInt(5) == 0 ? Items.BOOK : items.get(r.nextInt(items.size()));
            int seed = r.nextInt();

            // полки и преграды перед ними вокруг стола в начале координат
            level.blocks = new java.util.HashMap<>();
            var shelves = new StringBuilder("-");
            var blockers = new StringBuilder("-");
            int share = r.nextInt(5);
            for (int i = 0; i < EnchantingTableBlock.BOOKSHELF_OFFSETS.size(); i++) {
               BlockPos offset = EnchantingTableBlock.BOOKSHELF_OFFSETS.get(i);
               if (r.nextInt(4) < share) {
                  level.blocks.put(offset, Blocks.BOOKSHELF.defaultBlockState());
                  shelves.append(',').append(offset.getX()).append('/').append(offset.getY()).append('/').append(offset.getZ());
               }
               if (r.nextInt(12) == 0) {
                  BlockPos near = new BlockPos(offset.getX() / 2, offset.getY(), offset.getZ() / 2);
                  level.blocks.put(near, Blocks.STONE.defaultBlockState());
                  blockers.append(',').append(near.getX()).append('/').append(near.getY()).append('/').append(near.getZ());
               }
            }

            var line = new StringBuilder();
            line.append(BuiltInRegistries.ITEM.getId(item)).append(' ').append(seed).append(' ').append(shelves)
                  .append(' ').append(blockers);
            for (int button = 0; button < 3; button++) {
               var player = MenuOracle.clicker();
               player.enter(level);
               player.creative = true;
               seed(player, seed);
               var menu = new EnchantmentMenu(1, player.inventory, ContainerLevelAccess.create(level, BlockPos.ZERO));
               menu.getSlot(0).set(new ItemStack(item));
               if (button == 0) {
                  for (int i = 0; i < 3; i++) {
                     line.append(' ').append(menu.costs[i]).append(':').append(menu.enchantClue[i]).append(':').append(menu.levelClue[i]);
                  }
               }
               line.append(' ');
               if (!menu.clickMenuButton(player, button)) {
                  line.append('-');
                  continue;
               }
               ItemStack result = menu.getSlot(0).getItem();
               var enchantments = result.getOrDefault(
                     result.is(Items.ENCHANTED_BOOK) ? DataComponents.STORED_ENCHANTMENTS : DataComponents.ENCHANTMENTS,
                     net.minecraft.world.item.enchantment.ItemEnchantments.EMPTY);
               line.append(BuiltInRegistries.ITEM.getId(result.getItem()));
               for (var entry : enchantments.entrySet()) {
                  line.append(',').append(holders.getId(entry.getKey())).append(':').append(entry.getIntValue());
               }
            }
            w.print(line.append('\n'));
         }
      }
      System.out.println("предметов с зачаровываемостью: " + items.size());
   }

   private static void seed(MenuOracle.Clicker player, int seed) {
      try {
         var field = net.minecraft.world.entity.player.Player.class.getDeclaredField("enchantmentSeed");
         field.setAccessible(true);
         field.setInt(player, seed);
         var random = net.minecraft.world.entity.Entity.class.getDeclaredField("random");
         random.setAccessible(true);
         random.set(player, RandomSource.create(seed));
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }
}
