import com.mojang.brigadier.StringReader;
import io.netty.buffer.ByteBufUtil;
import io.netty.buffer.Unpooled;
import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;
import net.minecraft.commands.arguments.item.ItemParser;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.ItemContainerContents;

/** Содержимое ящиков в сетевом виде: сервер проходит такие байты без длин значений. */
public class ContentsOracle {
   /** Предметы записью команды /give, вместе они задевают все разбираемые компоненты. */
   private static String[] items() {
      return new String[] {
         "diamond_sword[damage=7,custom_name=\"Blade\",repair_cost=3,enchantments={\"minecraft:sharpness\":3,\"minecraft:unbreaking\":2}]",
         "enchanted_book[stored_enchantments={\"minecraft:mending\":1}]",
         "stick[lore=[\"a\",{text:\"b\",color:\"red\"}],rarity=\"epic\",item_model=\"minecraft:diamond\",enchantment_glint_override=true,max_stack_size=7]",
         "leather_chestplate[dyed_color=1193046,trim={material:\"minecraft:redstone\",pattern:\"minecraft:coast\"},unbreakable={},!attribute_modifiers]",
         "potion[potion_contents={potion:\"minecraft:strength\",custom_color:255,custom_name:\"x\"}]",
         "potion[potion_contents={custom_effects:[{id:\"minecraft:speed\",amplifier:1,duration:100,hidden_effect:{duration:5}}]},potion_duration_scale=0.5f]",
         "suspicious_stew[suspicious_stew_effects=[{id:\"minecraft:speed\",duration:40}]]",
         "writable_book[writable_book_content={pages:[\"a\",\"b\"]}]",
         "written_book[written_book_content={title:\"t\",author:\"a\",pages:[\"p\",{raw:\"r\",filtered:\"f\"}]}]",
         "white_banner[banner_patterns=[{pattern:\"minecraft:creeper\",color:\"red\"},{pattern:\"minecraft:flower\",color:\"blue\"}]]",
         "shield[base_color=\"red\",banner_patterns=[{pattern:\"minecraft:creeper\",color:\"black\"}]]",
         "decorated_pot[pot_decorations=[\"minecraft:brick\",\"minecraft:heart_pottery_sherd\",\"minecraft:brick\",\"minecraft:brick\"]]",
         "crossbow[charged_projectiles=[{id:\"minecraft:arrow\"}]]",
         "bundle[bundle_contents=[{id:\"minecraft:stone\",count:4},{id:\"minecraft:diamond_sword\",components:{\"minecraft:damage\":2}}]]",
         "chest[container=[{slot:1,item:{id:\"minecraft:dirt\",count:2,components:{\"minecraft:custom_name\":\"d\"}}}]]",
         "filled_map[map_id=5,map_color=100,map_decorations={\"x\":{type:\"minecraft:red_x\",x:1.0d,z:2.0d,rotation:0f}}]",
         "firework_rocket[fireworks={flight_duration:2,explosions:[{shape:\"star\",colors:[1,2],fade_colors:[3],has_trail:true,has_twinkle:true}]}]",
         "firework_star[firework_explosion={shape:\"creeper\",colors:[5]}]",
         "compass[lodestone_tracker={target:{dimension:\"minecraft:overworld\",pos:[I;1,2,3]},tracked:false}]",
         "ominous_bottle[ominous_bottle_amplifier=2]",
         "stone[custom_data={a:1},custom_model_data={floats:[1.0f],flags:[true],strings:[\"x\"],colors:[7]},tooltip_display={hide_tooltip:false,hidden_components:[\"minecraft:lore\"]}]",
         "player_head[profile={name:\"Notch\"}]",
         "player_head[profile={id:[I;1,2,3,4],name:\"x\",properties:[{name:\"textures\",value:\"abc\",signature:\"s\"}]},note_block_sound=\"minecraft:block.note_block.harp\"]",
         "oak_stairs[block_state={facing:\"east\"}]",
         "chest[lock={count:1},container_loot={loot_table:\"minecraft:chests/simple_dungeon\",seed:4L}]",
         "goat_horn[instrument=\"minecraft:ponder_goat_horn\"]",
         "pig_spawn_egg[entity_data={id:\"minecraft:pig\",NoAI:true}]",
         "axolotl_bucket[bucket_entity_data={Health:5.0f},minecraft:axolotl/variant=\"gold\"]",
         "chest[block_entity_data={id:\"minecraft:chest\",x:1}]",
         "beehive[bees=[{entity_data:{id:\"minecraft:bee\"},min_ticks_in_hive:600,ticks_in_hive:3}]]",
         "knowledge_book[recipes=[\"minecraft:stick\"]]",
         "debug_stick[debug_stick_state={\"minecraft:oak_stairs\":\"facing\"}]",
         "painting[minecraft:painting/variant=\"minecraft:kebab\"]",
      };
   }

   static void run(Path golden, int cases) throws IOException {
      CraftOracle.boot();
      var parser = new ItemParser(CraftOracle.registries);
      List<ItemStack> made = new ArrayList<>();
      for (String text : items()) {
         try {
            made.add(parser.parse(new StringReader(text)).createItemStack(1));
         } catch (com.mojang.brigadier.exceptions.CommandSyntaxException e) {
            throw new IllegalStateException(text, e);
         }
      }
      try (var w = new PrintWriter(Files.newBufferedWriter(golden, StandardCharsets.UTF_8))) {
         for (int n = 0; n < cases; n++) {
            var random = new Random(n * 4001L + 7);
            List<ItemStack> slots = new ArrayList<>();
            int size = 1 + random.nextInt(6);
            for (int i = 0; i < size; i++) {
               // в первых случаях каждый предмет списка хоть раз идет первым
               int pick = i == 0 && n < made.size() ? n : random.nextInt(made.size());
               slots.add(i > 0 && random.nextInt(4) == 0 ? ItemStack.EMPTY : made.get(pick).copy());
            }
            // хвост показывает, что разбор дошел до конца
            slots.add(new ItemStack(Items.STONE, 7));
            var buf = new RegistryFriendlyByteBuf(Unpooled.buffer(), CraftOracle.registries);
            ItemContainerContents.STREAM_CODEC.encode(buf, ItemContainerContents.fromItems(slots));
            w.print(ByteBufUtil.hexDump(buf));
            for (int i = 0; i < slots.size(); i++) {
               ItemStack stack = slots.get(i);
               if (stack.isEmpty()) continue;
               w.print(" " + i + ":" + BuiltInRegistries.ITEM.getId(stack.getItem()) + ":" + stack.getCount() + ":" + stack.getComponentsPatch().size());
            }
            w.println();
         }
      }
      System.out.println("предметов с компонентами: " + made.size());
   }
}
