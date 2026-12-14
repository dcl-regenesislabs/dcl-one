/**
 * The explorers' built-in animations, by the bare names a scene plays them with
 * (`AvatarShape.expressionTriggerId`, the Play animation action). They are the emotes of the
 * `urn:decentraland:off-chain:base-emotes` and `urn:decentraland:off-chain:base-scene-emotes`
 * collections; the names are case sensitive.
 *
 * The Bevy explorer plays a bare name only when it is letters and digits
 * (`crates/avatar/src/lib.rs`, the AvatarShape emote), so every name here must be one.
 */
export const BUILT_IN_EMOTES: { value: string; label: string }[] = [
  { value: 'wave', label: 'Wave' },
  { value: 'fistpump', label: 'Fist pump' },
  { value: 'robot', label: 'Robot' },
  { value: 'raiseHand', label: 'Raise hand' },
  { value: 'clap', label: 'Clap' },
  { value: 'money', label: 'Money' },
  { value: 'kiss', label: 'Kiss' },
  { value: 'tik', label: 'Tik' },
  { value: 'hammer', label: 'Hammer' },
  { value: 'tektonik', label: 'Tektonik' },
  { value: 'dontsee', label: "Don't see" },
  { value: 'handsair', label: 'Hands in the air' },
  { value: 'shrug', label: 'Shrug' },
  { value: 'disco', label: 'Disco' },
  { value: 'dab', label: 'Dab' },
  { value: 'headexplode', label: 'Head explode' },
  { value: 'buttonDown', label: 'Press a button down' },
  { value: 'buttonFront', label: 'Press a button in front' },
  { value: 'getHit', label: 'Get hit' },
  { value: 'knockOut', label: 'Knock out' },
  { value: 'lever', label: 'Pull a lever' },
  { value: 'openChest', label: 'Open a chest' },
  { value: 'openDoor', label: 'Open a door' },
  { value: 'punch', label: 'Punch' },
  { value: 'push', label: 'Push' },
  { value: 'swingWeaponOneHand', label: 'Swing a weapon, one hand' },
  { value: 'swingWeaponTwoHands', label: 'Swing a weapon, two hands' },
  { value: 'throw', label: 'Throw' },
  { value: 'sittingChair1', label: 'Sitting on a chair 1' },
  { value: 'sittingChair2', label: 'Sitting on a chair 2' },
  { value: 'sittingGround1', label: 'Sitting on the ground 1' },
  { value: 'sittingGround2', label: 'Sitting on the ground 2' },
];
