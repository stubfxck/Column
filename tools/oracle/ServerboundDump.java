import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HexFormat;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.RegistryAccess;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.GameProtocols;
import net.minecraft.network.protocol.game.ServerGamePacketListener;
import net.minecraft.network.protocol.game.ServerboundPlayerAbilitiesPacket;
import net.minecraft.network.protocol.game.ServerboundPlayerActionPacket;
import net.minecraft.network.protocol.game.ServerboundPlayerCommandPacket;
import net.minecraft.network.protocol.game.ServerboundPlayerInputPacket;
import net.minecraft.network.protocol.game.ServerboundSetCarriedItemPacket;
import net.minecraft.network.protocol.game.ServerboundSetCreativeModeSlotPacket;
import net.minecraft.network.protocol.game.ServerboundSwingPacket;
import net.minecraft.network.protocol.game.ServerboundUseItemOnPacket;
import net.minecraft.network.protocol.game.ServerboundUseItemPacket;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.entity.player.Abilities;
import net.minecraft.world.entity.player.Input;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;

/**
 * Пакеты клиента, закодированные ванилью, для проверки разбора сервера: строки `имя hex`. Значения
 * полей повторены в тесте `column-protocol/tests/serverbound.rs`.
 */
final class ServerboundDump {
   static void run(Path file) throws IOException {
      RegistryAccess.Frozen access = StructureOracle.registries();
      var protocol = GameProtocols.SERVERBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(access), () -> true);
      var pos = new BlockPos(-3, 70, 1000);
      var click = new BlockHitResult(new Vec3(-2.75, 70.5, 1001.0), Direction.WEST, pos, false);
      var inside = new BlockHitResult(new Vec3(-2.5, 71.0, 1000.5), Direction.UP, pos, true);
      var low = new BlockPos(15, -64, -16);
      var flying = new Abilities();
      flying.flying = true;
      StringBuilder out = new StringBuilder();
      record Named(String name, Packet<? super ServerGamePacketListener> packet) {
      }
      Named[] packets = {
         new Named("use_item_on", new ServerboundUseItemOnPacket(InteractionHand.MAIN_HAND, click, 77)),
         new Named("use_item_on_off_hand", new ServerboundUseItemOnPacket(InteractionHand.OFF_HAND, inside, 300)),
         new Named("player_action", new ServerboundPlayerActionPacket(ServerboundPlayerActionPacket.Action.START_DESTROY_BLOCK, low, Direction.DOWN, 5)),
         new Named("player_action_swap", new ServerboundPlayerActionPacket(ServerboundPlayerActionPacket.Action.SWAP_ITEM_WITH_OFFHAND, BlockPos.ZERO, Direction.UP, 0)),
         new Named("set_carried_item", new ServerboundSetCarriedItemPacket(7)),
         new Named("set_creative_mode_slot", new ServerboundSetCreativeModeSlotPacket((short) 36, new ItemStack(Items.STONE, 64))),
         new Named("set_creative_mode_slot_empty", new ServerboundSetCreativeModeSlotPacket((short) 45, ItemStack.EMPTY)),
         new Named("player_input_sneak", new ServerboundPlayerInputPacket(new Input(false, false, false, false, false, true, false))),
         new Named("player_input_move", new ServerboundPlayerInputPacket(new Input(true, false, true, false, true, false, true))),
         new Named("swing_off_hand", new ServerboundSwingPacket(InteractionHand.OFF_HAND)),
         new Named("player_command_stop_sprinting", command(300, ServerboundPlayerCommandPacket.Action.STOP_SPRINTING)),
         new Named("player_abilities_flying", new ServerboundPlayerAbilitiesPacket(flying)),
         new Named("use_item", new ServerboundUseItemPacket(InteractionHand.OFF_HAND, 300, -91.5F, 30.25F)),
      };
      for (Named named : packets) {
         ByteBuf buf = Unpooled.buffer();
         protocol.codec().encode(buf, named.packet);
         byte[] bytes = new byte[buf.readableBytes()];
         buf.readBytes(bytes);
         out.append(named.name).append(' ').append(HexFormat.of().formatHex(bytes)).append('\n');
      }
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Открытый конструктор требует сущность, поэтому пакет собирается конструктором чтения. */
   private static ServerboundPlayerCommandPacket command(int entity, ServerboundPlayerCommandPacket.Action action) {
      var buf = new FriendlyByteBuf(Unpooled.buffer());
      buf.writeVarInt(entity);
      buf.writeEnum(action);
      buf.writeVarInt(0);
      try {
         var read = ServerboundPlayerCommandPacket.class.getDeclaredConstructor(FriendlyByteBuf.class);
         read.setAccessible(true);
         return read.newInstance(buf);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }
}
