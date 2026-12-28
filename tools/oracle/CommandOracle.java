import com.mojang.brigadier.arguments.StringArgumentType;
import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.ParseResults;
import com.mojang.brigadier.context.CommandContext;
import com.mojang.brigadier.context.CommandContextBuilder;
import com.mojang.brigadier.context.ContextChain;
import com.mojang.brigadier.context.ParsedCommandNode;
import com.mojang.brigadier.exceptions.CommandSyntaxException;
import com.mojang.brigadier.tree.ArgumentCommandNode;
import com.mojang.brigadier.tree.CommandNode;
import io.netty.buffer.Unpooled;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Random;
import net.minecraft.SharedConstants;
import net.minecraft.commands.CommandBuildContext;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.commands.arguments.blocks.BlockInput;
import net.minecraft.commands.arguments.blocks.BlockStateParser;
import net.minecraft.commands.arguments.coordinates.Coordinates;
import net.minecraft.commands.synchronization.ArgumentTypeInfo;
import net.minecraft.commands.synchronization.ArgumentTypeInfos;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Holder;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.contents.TranslatableContents;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.permissions.LevelBasedPermissionSet;
import net.minecraft.server.permissions.PermissionLevel;
import net.minecraft.world.flag.FeatureFlags;

/**
 * Эталон команд (`ORACLE_ONLY=commands`): дерево с доводами, строки `/help` и разбор случайных строк
 * настоящим диспетчером ванили.
 */
final class CommandOracle {
   /** Команды, которые умеет сервер, в порядке регистрации. */
   private static final List<String> COMMANDS = List.of(
      "advancement", "attribute", "execute", "bossbar", "clear", "clone", "damage", "data", "datapack", "defaultgamemode", "difficulty", "effect", "me", "enchant", "experience", "xp", "fill", "fillbiome", "forceload", "function", "gamemode",
      "gamerule", "give", "help", "item", "kick", "kill", "list", "locate", "loot", "msg", "tell", "w", "swing", "particle", "playsound", "random", "reload", "recipe", "return", "rotate", "say",
      "schedule", "scoreboard", "seed", "version", "setblock", "spawnpoint", "setworldspawn", "spectate", "spreadplayers", "stopsound", "stopwatch", "summon", "tag", "team", "teammsg", "tm",
      "teleport", "tp", "tellraw", "tick", "time", "title", "trigger", "waypoint", "weather", "worldborder", "ban-ip", "banlist", "ban", "deop", "op", "pardon", "pardon-ip",
      "save-all", "save-off", "save-on", "setidletimeout", "stop", "transfer", "whitelist");

   private static final String[] HEX_COLORS = {"F00", "ff8000", "123456", "0", "12345", "1234567", "abc", ""};

   private static final String[] COMPONENTS = {
      "hello", "\"two words\"", "{text:\"a\"}", "{text:5}", "{}", "[]", "[\"a\",{text:\"b\",bold:1b}]",
      "{translate:\"k\",with:[1,\"a\",{text:\"c\"}]}", "{selector:\"@q\"}", "{selector:\"@a\"}", "{color:\"red\"}",
      "{text:\"a\",color:\"#12345\"}", "{text:\"a\",color:\"nope\"}", "1", "{keybind:\"key.jump\"}", "{text:\"a\",extra:[]}",
      "{text:\"a\",click_event:{action:\"run_command\",command:\"/help\"}}", "{text:\"a\",hover_event:{action:\"show_text\",value:\"b\"}}",
      "{text:\"a\",italic:\"yes\"}", "{\"text\":\"json\",\"color\":\"gold\"}", "{text:\"a\"", "[{text:\"a\"},2]"
   };

   private static final String[] NAMES = {
      "Steve", "Alex", "\"Steve\"", "\"two words\"", "abcdefghijklmnop", "abcdefghijklmnopq", "100",
      "@a", "@p", "@s", "@e", "@r", "@n", "@x", "@", "1-2-3-4-5", "~", "\"open"
   };
   private static final String[] NUMBERS = {
      "0", "1", "-1", "100", "64", "-30.5", "2.0", ".5", "~", "~1", "~-2.5", "~0.5", "^", "^1", "^-2",
      "1e3", "--1", "x", "~x", "1.2.3", "99999999999"
   };
   private static final String[] MODES = {"survival", "creative", "adventure", "spectator", "Creative", "s", "1", "hardcore", "@a"};
   private static final String[] TIMES = {
      "0", "1", "10t", "5s", "1d", "0.5d", "-1", "-5s", "3x", "day", "1.5", "2147483647"
   };
   private static final String[] FLOATS = {"1", "0.5", "1000", "1001", "0", "0.000001", "-1", "abc", "2.5"};
   private static final String[] RESOURCES = {
      "minecraft:overworld", "overworld", "the_end", "minecraft:the_end", "nether", "minecraft:day",
      "day", "moon", "early_game", "villager_schedule", "Bad", "a:b:c", ":x", "noon"
   };
   private static final String[] KEYS = {
      "story/root", "minecraft:story/mine_stone", "oak_planks", "minecraft:stick", "nothing", "Bad", "a:b:c", "*", "a:b"
   };
   private static final String[] EFFECTS = {
      "speed", "minecraft:speed", "poison", "instant_health", "minecraft:instant_damage", "nothing", "Bad", "a:b:c",
      "minecraft:overworld"
   };
   private static final String[] ENTITIES = {
      "cow", "minecraft:zombie", "tnt", "player", "nothing", "Bad", "a:b:c", ":x"
   };
   private static final String[] DAMAGES = {
      "fall", "minecraft:generic", "player_attack", "in_fire", "nothing", "Bad", "a:b:c"
   };
   private static final String[] ENCHANTMENTS = {
      "sharpness", "minecraft:flame", "mending", "nothing", "Bad", "a:b:c"
   };
   private static final String[] RANGES = {
      "0..5", "0", "-5", "-100..", "..100", "5..1", "1.5", "..", "a", "5...6", "-2147483648..2147483647", "1..1", "1..2..3", "--1"
   };
   private static final String[] PHRASES = {
      "localhost", "\"two words\"", "a.b", "\"open", "'x'", "@a", "a:b", "\"a\\\"b\"", "\"a\\n\""
   };
   private static final String[] COMPOUNDS = {
      "{}", "{NoAI:1b}", "{Health:5.0f,Color:3b}", "{a:[1,2],b:\"c d\"}", "abc", "1", "[1]"
   };
   private static final String[] LOCATIONS = {
      "noon", "day", "night", "midnight", "minecraft:noon", "wake_up_from_sleep", "nothing", "a:b:c", "UP"
   };
   private static final String[] PARTICLES = {
      "flame", "minecraft:flame", "heart", "dust{color:[1.0,0.0,0.0],scale:1.0}", "dust{color:16711680,scale:2.0f}",
      "block{block_state:\"stone\"}", "block{block_state:{Name:\"minecraft:oak_log\",Properties:{axis:\"x\"}}}",
      "entity_effect{color:[1.0,1.0,1.0,1.0]}", "shriek{delay:3}", "sculk_charge{roll:0.5f}", "nothing", "a:b:c", "Bad"
   };
   private static final String[] ATTRIBUTES = {
      "max_health", "minecraft:movement_speed", "scale", "armor", "nothing", "Bad", "a:b:c"
   };
   private static final String[] ONE_SLOT = {
      "container.0", "container.53", "container.54", "hotbar.5", "inventory.26", "enderchest.3", "weapon", "weapon.offhand",
      "armor.head", "armor.*", "weapon.*", "contents", "saddle", "player.cursor", "nothing", "container.*"
   };
   private static final String[] MODIFIERS = {"nothing", "minecraft:nothing", "some/thing"};
   private static final String[] DIMENSIONS = {
      "overworld", "minecraft:the_nether", "the_end", "minecraft:overworld", "nether", "a:b:c", "Nether", "a:b"
   };
   private static final String[] BIOMES = {
      "plains", "minecraft:desert", "no_such_biome", "Plains", "#is_forest", "#minecraft:is_ocean", "#no_such_tag", "#", "a:b:c"
   };
   private static final String[] FLAGS = {"true", "false", "TRUE", "1", "yes", "\"true\"", "'false'", "tru"};
   private static final String[] INTEGERS = {
      "0", "1", "-1", "-2", "3", "8", "9", "128", "100000", "2147483647", "2147483648", "1.5", "abc", "--1"
   };
   private static final String[] BLOCKS = {
      "stone", "minecraft:stone", "air", "oak_log", "oak_log[axis=x]", "oak_log[axis=q]", "oak_log[x=1]",
      "oak_log[axis=x,axis=y]", "oak_log[ axis = z ]", "oak_log[axis]", "oak_log[axis=x", "oak_log[",
      "oak_log[]", "oak_stairs[facing=east,half=top]", "water[level=3]", "redstone_wire[power=15]",
      "no_such_block", "#logs", "#minecraft:no_such_tag", "stone[]", "stone[a=b]", "Stone", "lever[powered=true"
   };
   private static final String[] ITEMS = {
      "stone", "minecraft:stone", "diamond_sword", "oak_sign", "no_such_item", "Diamond", "a:b:c", "minecraft:",
      // неизвестные теги этот набор реестров не различает: их проверяет свой тест сервера
      ":stick", "air", "#planks", "#minecraft:logs", "*", "**", "stone*", "dirt,"
   };
   private static final String[] WORDS = {
      "hello", "world", "@a", "@x", "@", "destroy", "keep", "replace", "strict", "hollow", "outline",
      "facing", "entity", "eyes", "feet", "uuids", "flush", "of", "time", "gametime", "repetition", "1"
   };

   private static final String[] ADDRESSES = {
      "127.0.0.1", "10.0.0.1", "Steve", "1.2.3", "256.1.1.1", "::1", "a_b", "x+y", "\"q\"", "@a", "ips"
   };

   private static final String[] HOLDERS = {
      "Steve", "Alex", "*", "#fake", "@a", "@s", "@e", "@p", "@x", "a.b", "1-2-3-4-5", "\"q\"", "@e[limit=1]", "@e[limit=2]"
   };
   private static final String[] OBJECTIVES = {"kills", "a.b", "a_b+c-d", "\"q\"", "*", "x:y", "1"};
   private static final String[] CRITERIA = {
      "dummy", "trigger", "health", "deathCount", "teamkill.red", "killedByTeam.white", "teamkill.pink",
      "minecraft.mined:minecraft.stone", "used:stone", "minecraft:used:stone", "killed:cow", "custom:jump",
      "minecraft.custom:minecraft.jump", "used:no_such_item", "nothing:stone", "air", "Dummy", "used:", ":", "xp", "mined:diamond_sword"
   };
   private static final String[] OPERATIONS = {"=", "+=", "-=", "*=", "/=", "%=", "<", ">", "><", "==", "+", "<>"};
   private static final String[] SLOTS = {
      "sidebar", "list", "below_name", "sidebar.team.red", "sidebar.team.pink", "Sidebar", "sidebar.team.", "1"
   };
   private static final String[] TEAM_COLORS = {"red", "dark_blue", "white", "Red", "reset", "orange"};
   private static final String[] STYLES = {
      "{}", "{bold:1b}", "{color:\"red\"}", "{color:\"nope\"}", "{italic:\"yes\"}", "{bold:true,color:\"#123456\"}", "1",
      "[]", "{text:\"a\"}", "{font:5}", "{insertion:\"x\",underlined:0b}"
   };

   private static final String[] PATHS = {
      "a", "a.b", "a[0]", "a[]", "a[-1].b", "a{b:1}", "{a:1}", "{a:1}.b", "a[{b:1}]", "\"a b\".c", "'a'.b", "a..b", ".a",
      "a.", "a[", "a[x]", "a[0", "a{", "a b", "[0]", "[]", "[{}]", "a]", "a}", "a[0]b", "a{}b", "Items[{Slot:0b}].id", "\"\""
   };
   private static final String[] TAGS = {
      "1", "1.5", "1b", "\"a\"", "abc", "{a:1}", "[1,2]", "[B;1b]", "true", "{", "[1,", "\"open", "-5L"
   };
   private static final String[] SWIZZLES = {"x", "xy", "xyz", "zyx", "xx", "w", "X", "xyzz", "a"};
   private static final String[] HEIGHTMAPS = {
      "world_surface", "ocean_floor", "motion_blocking", "motion_blocking_no_leaves", "WORLD_SURFACE",
      "world_surface_wg", "nothing"
   };
   private static final String[] ITEM_SLOTS = {
      "container.0", "container.53", "container.54", "container.*", "hotbar.3", "hotbar.9", "inventory.26",
      "armor.head", "armor.*", "weapon", "weapon.*", "weapon.offhand", "contents", "saddle", "horse.chest",
      "player.cursor", "player.crafting.3", "enderchest.26", "villager.7", "horse.0", "*", "nothing", "container"
   };
   private static final String[] DECIMAL_RANGES = {
      "0..5", "0", "-5", "-100..", "..100", "5..1", "1.5", "..", "a", "1.5..2.5", ".5..", "1..2..3", "1e3", "--1"
   };
   private static final String[] PREDICATES = {"nothing", "minecraft:nothing", "a/b", "{}"};
   private static final String[] STRUCTURES = {
      "village_plains", "minecraft:stronghold", "#village", "#minecraft:ocean_ruin", "nothing", "Bad", "a:b:c", "#"
   };
   private static final String[] PLACES = {
      "armorer", "minecraft:bee_nest", "#village", "#minecraft:acquirable_job_site", "nothing", "Bad", "a:b:c"
   };
   private static final String[] FUNCTIONS = {"a", "minecraft:a/b", "#a", "#minecraft:load", "Bad", "a:b:c", "#"};

   /** Битые записи SNBT: случайный подбор их почти не дает. */
   private static final String[] BROKEN = {
      "{a:1", "{a:1 ", "{a 1}", "{a:1 b:2}", "{a:[1 2]}", "{a:[1,2}", "{a:\"b}", "{:1}", "{a:}", "{,}", "{a:1,}", "{a:{b:1}", "{a:1}}", "{a:\"\\q\"}", "{a:1;}", "{\"a\":1", "{a:[", "{a", "{", "{a:,b:1}", "{a:[1,,2]}", "{a: 1 }", "{a:999b}", "{a:1.5.5}", "{a:true,b:FALSE}", "{a:bool(1)}", "[", "[1", "[1 2]", "[1,", "\"open", "'open", "{a:\"x\" y}", "[{}", "{a:[}", "{a:]", "}", "]", ",", "{a::1}", "[B;1", "[B;1,x]", "[I;1.5]", "[L;\"a\"]", "[B; 1b, 2b]", "{a:- 1}", "{a:.}", "{a:1e}"
   };

   private static final StringBuilder OUT = new StringBuilder();

   static void run(Path out, int cases) throws IOException {
      SharedConstants.tryDetectVersion();
      Bootstrap.bootStrap();
      CommandBuildContext context = CommandBuildContext.simple(VanillaRegistries.createLookup(), FeatureFlags.VANILLA_SET);
      CommandDispatcher<CommandSourceStack> dispatcher =
         new Commands(Commands.CommandSelection.DEDICATED, context).getDispatcher();
      CommandSourceStack[] sources = new CommandSourceStack[5];
      for (int level = 0; level < 5; level++) {
         var permissions = LevelBasedPermissionSet.forLevel(PermissionLevel.byId(level));
         sources[level] = Commands.createCompilationContext(permissions);
      }
      for (int level = 0; level < 5; level++) {
         for (String name : COMMANDS) {
            tree(dispatcher.getRoot().getChild(name), name, level, sources[level]);
         }
         help(dispatcher, level, sources[level]);
      }
      Random random = new Random(7);
      for (int i = 0; i < cases; i++) {
         int level = random.nextInt(4) == 0 ? random.nextInt(5) : 4;
         parse(dispatcher, input(dispatcher, random), level, sources[level]);
      }
      for (String broken : BROKEN) {
         parse(dispatcher, "summon cow ~ ~ ~ " + broken, 4, sources[4]);
         parse(dispatcher, "tellraw @a " + broken, 4, sources[4]);
      }
      Files.writeString(out, OUT.toString());
   }

   private static void line(String... fields) {
      OUT.append(String.join("\t", fields)).append('\n');
   }

   private static void tree(CommandNode<CommandSourceStack> node, String path, int level, CommandSourceStack source) {
      if (!node.canUse(source)) {
         return;
      }
      String type = "literal";
      if (node instanceof ArgumentCommandNode<?, ?> argument) {
         ArgumentTypeInfo.Template<?> template = ArgumentTypeInfos.unpack(argument.getType());
         FriendlyByteBuf buffer = new FriendlyByteBuf(Unpooled.buffer());
         write(template, buffer);
         StringBuilder hex = new StringBuilder();
         while (buffer.isReadable()) {
            hex.append(String.format("%02x", buffer.readByte() & 255));
         }
         type = BuiltInRegistries.COMMAND_ARGUMENT_TYPE.getKey(template.type()) + ":" + hex;
      }
      String redirect = node.getRedirect() == null ? "-" : node.getRedirect().getName();
      String suggests = "-";
      if (node instanceof ArgumentCommandNode<?, ?> argument && argument.getCustomSuggestions() != null) {
         suggests = net.minecraft.commands.synchronization.SuggestionProviders.getName(argument.getCustomSuggestions()).toString();
      }
      line("tree", String.valueOf(level), path, type, node.getCommand() == null ? "-" : "run", redirect, suggests);
      for (CommandNode<CommandSourceStack> child : node.getChildren()) {
         tree(child, path + " " + child.getName(), level, source);
      }
   }

   @SuppressWarnings("unchecked")
   private static <T extends ArgumentTypeInfo.Template<?>> void write(T template, FriendlyByteBuf buffer) {
      ArgumentTypeInfo<?, T> info = (ArgumentTypeInfo<?, T>) template.type();
      info.serializeToNetwork(template, buffer);
   }

   private static void help(CommandDispatcher<CommandSourceStack> dispatcher, int level, CommandSourceStack source) {
      var usage = dispatcher.getSmartUsage(dispatcher.getRoot(), source);
      usage.forEach((node, text) -> {
         if (COMMANDS.contains(node.getName())) {
            line("help", String.valueOf(level), "-", text);
         }
      });
      List<String> asked = new ArrayList<>(COMMANDS);
      asked.addAll(List.of(
         "time of the_end", "time of the_end query", "time query", "tp Steve", "teleport Steve 1 2 3",
         "teleport Steve 1 2 3 facing", "fill 1 2 3 4 5 6 stone", "fill 1 2 3 4 5 6 stone replace",
         "setblock 1 2 3 stone", "weather rain", "msg Steve", "tell Steve hi", "nothing", "time junk",
         "setworldspawn 1 2 3", "list uuids", "difficulty easy", "gamerule keep_inventory",
         "gamerule minecraft:random_tick_speed", "help help", "gamemode creative", "gamemode spectator Steve",
         "execute run", "execute as Steve", "execute if block 1 2 3 stone", "execute store result score Steve a",
         "data get entity Steve", "data modify storage a b set", "function a", "return run", "schedule function a",
         "datapack create a", "datapack enable a"));
      for (String command : asked) {
         var parsed = dispatcher.parse(command, source);
         if (parsed.getContext().getNodes().isEmpty()) {
            line("help", String.valueOf(level), command, "?");
            continue;
         }
         List<ParsedCommandNode<CommandSourceStack>> nodes = parsed.getContext().getNodes();
         var lines = dispatcher.getSmartUsage(nodes.get(nodes.size() - 1).getNode(), source);
         for (String text : lines.values()) {
            line("help", String.valueOf(level), command, parsed.getReader().getString() + " " + text);
         }
      }
   }

   private static String pick(Random random, String[] pool) {
      return pool[random.nextInt(pool.length)];
   }

   private static String coordinates(Random random, int count) {
      boolean local = random.nextInt(6) == 0;
      StringBuilder out = new StringBuilder();
      for (int i = 0; i < count; i++) {
         if (i > 0) {
            out.append(' ');
         }
         if (random.nextInt(8) == 0) {
            out.append(pick(random, NUMBERS));
         } else if (local) {
            out.append('^').append(random.nextBoolean() ? "" : String.valueOf(random.nextInt(9) - 4));
         } else if (random.nextInt(3) == 0) {
            out.append('~').append(random.nextBoolean() ? "" : String.valueOf(random.nextInt(9) - 4));
         } else {
            out.append(random.nextInt(200) - 100);
            if (random.nextInt(6) == 0) {
               out.append('.').append(random.nextInt(100));
            }
         }
      }
      return out.toString();
   }

   /** Строка по дереву со случайными доводами и порчей. */
   private static String input(CommandDispatcher<CommandSourceStack> dispatcher, Random random) {
      StringBuilder out = new StringBuilder();
      CommandNode<CommandSourceStack> node = dispatcher.getRoot().getChild(COMMANDS.get(random.nextInt(COMMANDS.size())));
      out.append(random.nextInt(40) == 0 ? "nothing" : node.getName());
      for (int depth = 0; depth < 9; depth++) {
         CommandNode<CommandSourceStack> at = node.getRedirect() == null ? node : node.getRedirect();
         List<CommandNode<CommandSourceStack>> children = new ArrayList<>(at.getChildren());
         if (at == dispatcher.getRoot()) {
            children.removeIf(child -> !COMMANDS.contains(child.getName()));
         }
         if (children.isEmpty() || random.nextInt(node.getCommand() == null ? 25 : 3) == 0) {
            break;
         }
         node = children.get(random.nextInt(children.size()));
         out.append(' ');
         if (!(node instanceof ArgumentCommandNode<?, ?> argument)) {
            out.append(node.getName());
            continue;
         }
         String type = argument.getType().getClass().getSimpleName();
         switch (type) {
            case "EntityArgument", "GameProfileArgument" -> out.append(pick(random, NAMES));
            case "Vec3Argument", "BlockPosArgument" -> out.append(coordinates(random, random.nextInt(12) == 0 ? 2 : 3));
            case "RotationArgument" -> out.append(coordinates(random, random.nextInt(8) == 0 ? 1 : 2));
            case "TimeArgument" -> out.append(pick(random, TIMES));
            case "Vec2Argument", "ColumnPosArgument" -> out.append(coordinates(random, random.nextInt(8) == 0 ? 1 : 2));
            case "FloatArgumentType", "DoubleArgumentType" -> out.append(pick(random, FLOATS));
            case "Ints" -> out.append(pick(random, RANGES));
            case "Floats" -> out.append(pick(random, DECIMAL_RANGES));
            case "NbtPathArgument" -> out.append(pick(random, PATHS));
            case "NbtTagArgument" -> out.append(pick(random, TAGS));
            case "SwizzleArgument" -> out.append(pick(random, SWIZZLES));
            case "HeightmapTypeArgument" -> out.append(pick(random, HEIGHTMAPS));
            case "SlotsArgument" -> out.append(pick(random, ITEM_SLOTS));
            case "LootPredicateArgument" -> out.append(pick(random, PREDICATES));
            case "FunctionArgument" -> out.append(pick(random, FUNCTIONS));
            case "ResourceArgument" -> out.append(pick(random, switch (argument.getName()) {
               case "effect" -> EFFECTS;
               case "entity" -> ENTITIES;
               case "damageType" -> DAMAGES;
               case "enchantment" -> ENCHANTMENTS;
               case "biome" -> BIOMES;
               case "attribute" -> ATTRIBUTES;
               default -> RESOURCES;
            }));
            case "ResourceKeyArgument" -> out.append(pick(random, KEYS));
            case "DimensionArgument" -> out.append(pick(random, DIMENSIONS));
            case "ResourceOrTagArgument" -> out.append(pick(random, argument.getName().equals("poi") ? PLACES : BIOMES));
            case "ResourceOrTagKeyArgument" -> out.append(pick(random, STRUCTURES));
            case "CompoundTagArgument" -> out.append(pick(random, COMPOUNDS));
            case "ComponentArgument" -> out.append(pick(random, COMPONENTS));
            case "IdentifierArgument" -> out.append(pick(random, LOCATIONS));
            case "ParticleArgument" -> out.append(pick(random, PARTICLES));
            case "SlotArgument" -> out.append(pick(random, ONE_SLOT));
            case "ResourceOrIdArgument", "LootModifierArgument", "LootTableArgument" -> out.append(pick(random, MODIFIERS));
            case "BlockStateArgument", "BlockPredicateArgument" -> out.append(pick(random, BLOCKS));
            case "GameModeArgument" -> out.append(pick(random, MODES));
            case "ScoreHolderArgument" -> out.append(pick(random, HOLDERS));
            case "ObjectiveArgument", "TeamArgument" -> out.append(pick(random, OBJECTIVES));
            case "ObjectiveCriteriaArgument" -> out.append(pick(random, CRITERIA));
            case "OperationArgument" -> out.append(pick(random, OPERATIONS));
            case "ScoreboardSlotArgument" -> out.append(pick(random, SLOTS));
            case "TeamColorArgument" -> out.append(pick(random, TEAM_COLORS));
            case "HexColorArgument" -> out.append(pick(random, HEX_COLORS));
            case "StyleArgument" -> out.append(pick(random, STYLES));
            case "ItemArgument", "ItemPredicateArgument" -> out.append(pick(random, ITEMS));
            case "BoolArgumentType" -> out.append(pick(random, FLAGS));
            case "IntegerArgumentType" -> out.append(pick(random, INTEGERS));
            case "EntityAnchorArgument" -> out.append(random.nextInt(4) == 0 ? "knees" : random.nextBoolean() ? "eyes" : "feet");
            case "StringArgumentType" -> {
               StringArgumentType string = (StringArgumentType) argument.getType();
               if (string.getType() == StringArgumentType.StringType.SINGLE_WORD) {
                  out.append(pick(random, ADDRESSES));
               } else if (string.getType() == StringArgumentType.StringType.QUOTABLE_PHRASE) {
                  out.append(pick(random, PHRASES));
               } else {
                  out.append(pick(random, WORDS));
                  while (random.nextBoolean()) {
                     out.append(' ').append(pick(random, WORDS));
                  }
               }
            }
            default -> {
               out.append(pick(random, WORDS));
               while (random.nextBoolean()) {
                  out.append(' ').append(pick(random, WORDS));
               }
            }
         }
      }
      String text = out.toString();
      return switch (random.nextInt(20)) {
         case 0 -> text.substring(0, random.nextInt(text.length() + 1));
         case 1 -> text + " " + pick(random, WORDS);
         case 2 -> text + " ";
         case 3 -> {
            int space = text.indexOf(' ', random.nextInt(text.length()));
            yield space < 0 ? text + pick(random, WORDS) : text.substring(0, space) + " " + text.substring(space);
         }
         default -> text;
      };
   }

   private static void parse(CommandDispatcher<CommandSourceStack> dispatcher, String input, int level, CommandSourceStack source) {
      // предикаты этот набор реестров не загружает и принимает любые, сверять тут нечего
      if (input.contains("if predicate ") || input.contains("unless predicate ")) {
         return;
      }
      ParseResults<CommandSourceStack> parsed = dispatcher.parse(input, source);
      // модификаторы предметов этот набор реестров тоже не загружает и принимает любые
      for (CommandContextBuilder<CommandSourceStack> at = parsed.getContext(); at != null; at = at.getChild()) {
         if (at.getArguments().containsKey("modifier") || at.getArguments().containsKey("loot_table")) {
            return;
         }
      }
      CommandSyntaxException error = Commands.getParseException(parsed);
      if (error == null && ContextChain.tryFlatten(parsed.getContext().build(input)).isEmpty()) {
         error = CommandSyntaxException.BUILT_IN_EXCEPTIONS.dispatcherUnknownCommand().createWithContext(parsed.getReader());
      }
      if (error != null) {
         Component message = (Component) error.getRawMessage();
         TranslatableContents contents = (TranslatableContents) message.getContents();
         List<String> args = new ArrayList<>();
         for (Object arg : contents.getArgs()) {
            args.add(arg instanceof Component component ? component.getString() : String.valueOf(arg));
         }
         // текст внутри этой ошибки собран кодеком, сервер его не повторяет
         if (contents.getKey().equals("argument.component.invalid") || contents.getKey().equals("argument.style.invalid")) {
            args.clear();
         }
         line("parse", String.valueOf(level), input, "error", contents.getKey(), String.valueOf(error.getCursor()), String.join("|", args));
         return;
      }
      List<String> nodes = new ArrayList<>();
      List<String> values = new ArrayList<>();
      for (CommandContextBuilder<CommandSourceStack> at = parsed.getContext(); at != null; at = at.getChild()) {
         CommandContext<CommandSourceStack> built = at.build(input);
         for (ParsedCommandNode<CommandSourceStack> node : at.getNodes()) {
            nodes.add(node.getNode().getName());
            if (node.getNode() instanceof ArgumentCommandNode<?, ?> argument) {
               String name = argument.getName();
               values.add(value(built, name, source));
            }
         }
      }
      line("parse", String.valueOf(level), input, "ok", String.join(" ", nodes), String.join("|", values));
   }

   private static String value(CommandContext<CommandSourceStack> context, String name, CommandSourceStack source) {
      Object value = context.getArgument(name, Object.class);
      if (value instanceof Coordinates coordinates) {
         if (name.equals("rotation") || name.equals("rot")) {
            var rotation = coordinates.getRotation(source);
            return String.format(Locale.ROOT, "%.4f %.4f", rotation.y, rotation.x);
         }
         var position = coordinates.getPosition(source);
         if (name.equals("pos") || name.equals("from") || name.equals("to")) {
            BlockPos block = BlockPos.containing(position);
            return block.getX() + " " + block.getY() + " " + block.getZ();
         }
         return String.format(Locale.ROOT, "%.4f %.4f %.4f", position.x, position.y, position.z);
      }
      if (value instanceof Integer || value instanceof String || value instanceof Boolean) {
         return value.toString();
      }
      if (value instanceof Float number) {
         return String.format(Locale.ROOT, "%.6f", number);
      }
      if (value instanceof Double number) {
         return String.format(Locale.ROOT, "%.6f", number);
      }
      if (value instanceof net.minecraft.advancements.predicates.MinMaxBounds.Ints range) {
         return range.min().map(String::valueOf).orElse("") + ".." + range.max().map(String::valueOf).orElse("");
      }
      if (value instanceof net.minecraft.commands.arguments.item.ItemInput input) {
         return input.item().unwrapKey().orElseThrow().identifier().toString();
      }
      if (value instanceof BlockInput block) {
         return BlockStateParser.serialize(block.getState());
      }
      if (value instanceof net.minecraft.commands.arguments.ResourceOrTagArgument.Result<?> result) {
         return result.asPrintable();
      }
      if (value instanceof net.minecraft.commands.arguments.ResourceOrTagKeyArgument.Result<?> result) {
         return result.asPrintable();
      }
      if (value instanceof Holder.Reference<?> holder) {
         return holder.key().identifier().toString();
      }
      if (value instanceof net.minecraft.resources.ResourceKey<?> key) {
         return key.identifier().toString();
      }
      if (value instanceof net.minecraft.resources.Identifier identifier) {
         return identifier.toString();
      }
      if (value instanceof net.minecraft.commands.arguments.EntityAnchorArgument.Anchor anchor) {
         return anchor.name().toLowerCase(Locale.ROOT);
      }
      if (value instanceof net.minecraft.world.level.GameType mode) {
         return mode.getName();
      }
      // селекторы, фильтры и сообщения сверяются только разбором
      return "*";
   }
}
