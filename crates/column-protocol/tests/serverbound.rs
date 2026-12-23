//! Разбор пакетов клиента, закодированных ванилью (`ORACLE_ONLY=serverbound`).

use std::collections::HashMap;

use column_protocol::item::ItemStack;
use column_protocol::serverbound::{Claim, Play, play};

#[test]
fn vanilla_packets_parse() {
    let golden = include_str!("golden/serverbound.txt");
    let packets: HashMap<&str, Vec<u8>> = golden
        .lines()
        .map(|line| {
            let (name, hex) = line.split_once(' ').unwrap();
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            (name, bytes)
        })
        .collect();
    let parse = |name: &str| play(&packets[name]).unwrap();

    let Play::UseItemOn(click) = parse("use_item_on") else {
        panic!("не щелчок");
    };
    assert_eq!((click.hand, click.face, click.sequence), (0, 4, 77));
    assert_eq!(click.position, (-3, 70, 1000));
    assert_eq!(click.cursor, [0.25, 0.5, 1.0]);
    assert!(!click.inside);
    let Play::UseItemOn(click) = parse("use_item_on_off_hand") else {
        panic!("не щелчок");
    };
    assert_eq!((click.hand, click.face, click.sequence), (1, 1, 300));
    assert_eq!(click.cursor, [0.5, 1.0, 0.5]);
    assert!(click.inside);

    let Play::Action(action) = parse("player_action") else {
        panic!("не действие");
    };
    assert_eq!((action.action, action.face, action.sequence), (0, 0, 5));
    assert_eq!(action.position, (15, -64, -16));
    let Play::Action(action) = parse("player_action_swap") else {
        panic!("не действие");
    };
    assert_eq!(action.action, 6);

    assert!(matches!(parse("set_carried_item"), Play::SetCarriedItem(7)));
    assert!(matches!(parse("change_game_mode"), Play::ChangeGameMode(3)));
    let Play::PickBlock {
        position,
        include_data,
    } = parse("pick_item_from_block")
    else {
        panic!("pick_item_from_block");
    };
    assert_eq!((position, include_data), ((15, -64, -16), true));
    let Play::UseItem(used) = parse("use_item") else {
        panic!("use_item");
    };
    assert_eq!((used.hand, used.sequence), (1, 300));
    assert_eq!((used.yaw, used.pitch), (-91.5, 30.25));
    let Play::SetCreativeSlot { slot, item } = parse("set_creative_mode_slot") else {
        panic!("не ячейка");
    };
    assert_eq!((slot, item), (36, Some(ItemStack::new(1, 64))));
    assert!(matches!(
        parse("set_creative_mode_slot_empty"),
        Play::SetCreativeSlot {
            slot: 45,
            item: None
        }
    ));
    assert!(matches!(parse("player_input_sneak"), Play::PlayerInput(32)));
    assert!(matches!(
        parse("player_input_move"),
        Play::PlayerInput(0x55)
    ));
    assert!(matches!(parse("swing_off_hand"), Play::Swing(1)));
    assert!(matches!(
        parse("player_command_stop_sprinting"),
        Play::PlayerCommand(2)
    ));
    assert!(matches!(
        parse("player_abilities_flying"),
        Play::Abilities { flying: true }
    ));

    // значение своего имени это NBT строки, убранный компонент только номером
    let Play::SetCreativeSlot {
        slot: 37,
        item: Some(sword),
    } = parse("set_creative_mode_slot_named")
    else {
        panic!("не меч");
    };
    assert_eq!(sword.components.added.len(), 1);
    assert_eq!(sword.components.added[0].1, [8, 0, 1, b'a']);
    assert_eq!(sword.components.removed.len(), 1);
    let (name, lore) = (sword.components.added[0].0, sword.components.removed[0]);

    let Play::ContainerClick(click) = parse("container_click") else {
        panic!("не клик");
    };
    assert_eq!((click.container, click.state), (3, 5));
    assert_eq!((click.slot, click.button, click.input), (12, 1, 5));
    let stone = Claim {
        item: 1,
        count: 10,
        added: Vec::new(),
        removed: Vec::new(),
    };
    assert_eq!(click.changed, [(13, Some(stone)), (40, None)]);
    assert_eq!(
        click.carried,
        Some(Claim {
            item: sword.item,
            count: 1,
            added: vec![name],
            removed: vec![lore],
        })
    );
    assert!(matches!(parse("container_close"), Play::ContainerClose(3)));
}
