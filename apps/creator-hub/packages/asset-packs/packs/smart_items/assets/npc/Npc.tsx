/** @jsx ReactEcs.createElement */
import type { Entity } from '@dcl/sdk/ecs';
import {
  AvatarShape,
  ColliderLayer,
  engine,
  InputAction,
  MeshCollider,
  pointerEventsSystem,
  Transform,
} from '@dcl/sdk/ecs';
import { Color4, Quaternion, Vector3 } from '@dcl/sdk/math';
import ReactEcs, { ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs';
import { readFile } from '~system/Runtime';
import { getWorldPosition, getWorldRotation } from '@dcl/asset-packs/dist/helpers';

// A number edited with a slider in the Creator Hub UI: Slider<min, max, step>
type Slider<_Min extends number, _Max extends number, _Step extends number = 1> = number;

/** One step of a conversation, as written in the dialogs file. */
type DialogLine = {
  /** What the NPC says. */
  text: string;
  /** The line shown after this one, when the player presses Next. */
  next?: string;
  /** Answers the player can pick. Each one leads to another line, or ends the conversation. */
  options?: { label: string; goTo?: string }[];
  /** An animation the NPC plays with this line: a built-in one (wave, clap…) or an `_emote.glb`. */
  animation?: string;
  /** Ends the conversation after this line. */
  end?: boolean;
};

type Dialogs = Record<string, DialogLine>;

// The hit box that makes the avatar clickable: avatars have no collider of their own.
const HIT_BOX_SIZE = Vector3.create(0.8, 1.9, 0.8);
// How much further than the talk distance the player can walk before the conversation closes.
const WALK_AWAY_MARGIN = 2;

const PANEL_COLOR = Color4.create(0.08, 0.07, 0.12, 0.92);
const OPTION_COLOR = Color4.create(1, 1, 1, 0.08);
const OPTION_HOVER_COLOR = Color4.create(0.99, 0.29, 0.38, 0.9);
const ACCENT = Color4.create(0.99, 0.29, 0.38, 1);
const MUTED = Color4.create(1, 1, 1, 0.6);

export class Npc {
  private dialogs: Dialogs = {};
  private loadError = '';
  private current: string | null = null;
  private hovered: string | null = null;
  private hitBox!: Entity;
  private playerNear = false;
  private subs: Record<string, Array<(arg?: Entity) => void>> = {};

  /**
   * A character players can talk to. Click it to start a conversation, written in a dialogs file
   * that you can edit without touching code. Dress it in the Avatar Shape component.
   *
   * @event click
   * @event approach
   *
   * @param dialogsFile - The conversation, a JSON file inside this smart item's folder (e.g. dialogs.json). Each line has a name, its text, and either a next line, answers to pick, or the end.
   * @param firstLine - The name of the line the conversation starts with.
   * @param speakerName - Name shown above the text. Leave empty to use the Avatar Shape name tag.
   * @param hoverText - Text shown when the player points at the character.
   * @param talkDistance - How close the player must be to start talking, in meters. Coming this close counts as approaching; walking further away closes the conversation.
   * @param turnToPlayer - Turn the character to face the player while they talk.
   */
  constructor(
    public src: string, // DO NOT REMOVE
    public entity: Entity, // DO NOT REMOVE
    public dialogsFile: string = 'dialogs.json',
    public firstLine: string = 'start',
    public speakerName: string = '',
    public hoverText: string = 'Talk',
    public talkDistance: Slider<1, 20, 0.5> = 6,
    public turnToPlayer: boolean = true,
  ) {}

  /**
   * Start function - called when the script is initialized
   */
  start() {
    this.hitBox = engine.addEntity();
    Transform.create(this.hitBox, {
      parent: this.entity,
      position: Vector3.create(0, HIT_BOX_SIZE.y / 2, 0),
      scale: HIT_BOX_SIZE,
    });
    MeshCollider.setBox(this.hitBox, ColliderLayer.CL_POINTER);
    pointerEventsSystem.onPointerDown(
      {
        entity: this.hitBox,
        opts: {
          button: InputAction.IA_POINTER,
          hoverText: this.hoverText,
          maxDistance: this.talkDistance,
        },
      },
      () => {
        this.emit('click');
        this.talk();
      },
    );

    ReactEcsRenderer.addUiRenderer(this.entity, () => this.renderDialog(), {
      virtualWidth: 1920,
      virtualHeight: 1080,
    });

    void this.loadDialogs();
  }

  /**
   * Update function - called every frame
   * @param _dt - Delta time since last frame (in seconds)
   */
  update(_dt: number) {
    const distance = this.distanceToPlayer();
    if (distance === undefined) return;
    // Fires once each time the player comes within talking distance.
    if (!this.playerNear && distance <= this.talkDistance) {
      this.playerNear = true;
      this.emit('approach');
    } else if (this.playerNear && distance > this.talkDistance + WALK_AWAY_MARGIN) {
      this.playerNear = false;
    }
    if (this.current !== null && distance > this.talkDistance + WALK_AWAY_MARGIN) {
      this.endConversation();
    }
  }

  /** Subscribe a reaction to this item's events ('click' / 'approach'). */
  onEvent(name: string, fn: (arg?: Entity) => void) {
    (this.subs[name] ??= []).push(fn);
  }

  /**
   * Starts the conversation from its first line
   * @action
   */
  public talk() {
    if (this.current !== null) return;
    if (this.turnToPlayer) this.facePlayer();
    this.goTo(this.firstLine);
  }

  /**
   * Closes the conversation
   * @action
   */
  public endConversation() {
    if (this.current === null) return;
    this.current = null;
    this.hovered = null;
  }

  private emit(name: string) {
    for (const fn of this.subs[name] ?? []) fn();
  }

  private goTo(name: string | undefined) {
    const line = name ? this.dialogs[name] : undefined;
    if (!line) {
      if (name && !this.loadError)
        console.error(`[Npc] No line named "${name}" in ${this.dialogsFile}`);
      // Still open while loading or on an error, so the player sees why nothing is said.
      if (this.loadError || !Object.keys(this.dialogs).length) this.current = name ?? '';
      else this.endConversation();
      return;
    }
    this.current = name!;
    this.hovered = null;
    if (line.animation) this.playAnimation(line.animation);
  }

  private advance() {
    const line = this.current !== null ? this.dialogs[this.current] : undefined;
    if (!line || line.end || !line.next) this.endConversation();
    else this.goTo(line.next);
  }

  private choose(option: { goTo?: string }) {
    if (option.goTo) this.goTo(option.goTo);
    else this.endConversation();
  }

  // ---- dialogs file

  private filePath(): string {
    const file = this.dialogsFile.trim();
    // A path from the scene root works too, so the file can live outside the item's folder.
    return file.startsWith('assets/') ? file : `${this.src}/${file}`;
  }

  private async loadDialogs() {
    const path = this.filePath();
    try {
      const { content } = await readFile({ fileName: path });
      const parsed = JSON.parse(decodeUtf8(content));
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
        throw new Error('the file must hold an object of named lines');
      }
      this.dialogs = parsed as Dialogs;
      this.loadError = '';
      // A conversation opened while the file was loading starts now.
      if (this.current !== null) this.goTo(this.current || this.firstLine);
    } catch (error) {
      this.loadError = `Could not read ${path}: ${error instanceof Error ? error.message : String(error)}`;
      console.error(`[Npc] ${this.loadError}`);
    }
  }

  // ---- avatar

  private playAnimation(animation: string) {
    const shape = AvatarShape.getMutableOrNull(this.entity);
    if (!shape) return;
    // A bare `_emote.glb` name is a file inside this item's folder.
    const isFile = animation.toLowerCase().endsWith('.glb');
    shape.expressionTriggerId =
      isFile && !animation.includes('/') ? `${this.src}/${animation}` : animation;
    // A lamport counter: each new value replays the animation.
    shape.expressionTriggerTimestamp = (shape.expressionTriggerTimestamp ?? -1) + 1;
  }

  // Both work in scene coordinates, so an NPC inside a group still turns to and hears the player.
  private facePlayer() {
    const player = Transform.getOrNull(engine.PlayerEntity);
    const self = Transform.getMutableOrNull(this.entity);
    if (!player || !self) return;
    const position = getWorldPosition(this.entity);
    const dx = player.position.x - position.x;
    const dz = player.position.z - position.z;
    if (dx === 0 && dz === 0) return;
    const facing = Quaternion.fromEulerDegrees(0, (Math.atan2(dx, dz) * 180) / Math.PI, 0);
    if (!self.parent) {
      self.rotation = facing;
      return;
    }
    // The rotation in the parent's space that turns the NPC to `facing` in the scene's: the scene
    // composes parent × local, so local = parent⁻¹ × facing.
    const parent = getWorldRotation(self.parent);
    const inverse = Quaternion.create(-parent.x, -parent.y, -parent.z, parent.w);
    self.rotation = Quaternion.multiply(inverse, facing);
  }

  private distanceToPlayer(): number | undefined {
    const player = Transform.getOrNull(engine.PlayerEntity);
    if (!player || !Transform.has(this.entity)) return undefined;
    return Vector3.distance(player.position, getWorldPosition(this.entity));
  }

  private displayName(): string {
    return this.speakerName || AvatarShape.getOrNull(this.entity)?.name || '';
  }

  // ---- UI

  private renderDialog() {
    if (this.current === null) return null;
    const line = this.dialogs[this.current];
    const text = line?.text ?? (this.loadError || '…');
    const options = line?.options ?? [];
    const name = this.displayName();
    return (
      <UiEntity
        uiTransform={{
          positionType: 'absolute',
          position: { bottom: 80, left: 0 },
          width: '100%',
          justifyContent: 'center',
        }}
      >
        <UiEntity
          uiTransform={{
            width: 860,
            flexDirection: 'column',
            padding: { top: 24, bottom: 24, left: 32, right: 32 },
            borderRadius: 16,
          }}
          uiBackground={{ color: PANEL_COLOR }}
        >
          <UiEntity uiTransform={{ width: '100%', height: 36, justifyContent: 'space-between' }}>
            <UiEntity
              uiTransform={{ height: 36 }}
              uiText={{ value: name, fontSize: 26, color: ACCENT, textAlign: 'middle-left' }}
            />
            <UiEntity
              uiTransform={{ width: 36, height: 36 }}
              uiText={{ value: 'X', fontSize: 22, color: MUTED, textAlign: 'middle-center' }}
              onMouseDown={() => this.endConversation()}
            />
          </UiEntity>
          <UiEntity
            uiTransform={{ width: '100%', minHeight: 90, margin: { top: 8, bottom: 16 } }}
            uiText={{
              value: text,
              fontSize: 28,
              color: Color4.White(),
              textAlign: 'top-left',
              textWrap: 'wrap',
            }}
          />
          {options.length ? (
            <UiEntity uiTransform={{ width: '100%', flexDirection: 'column' }}>
              {options.map((option, index) => this.renderOption(option, index))}
            </UiEntity>
          ) : (
            <UiEntity uiTransform={{ width: '100%', justifyContent: 'flex-end' }}>
              {line
                ? this.renderButton(line.end || !line.next ? 'Close' : 'Next', 'next', () =>
                    this.advance(),
                  )
                : null}
            </UiEntity>
          )}
        </UiEntity>
      </UiEntity>
    );
  }

  private renderOption(option: { label: string; goTo?: string }, index: number) {
    const key = `option-${index}`;
    return (
      <UiEntity
        key={key}
        uiTransform={{
          width: '100%',
          height: 52,
          margin: { top: 6 },
          padding: { left: 20, right: 20 },
          borderRadius: 10,
        }}
        uiBackground={{ color: this.hovered === key ? OPTION_HOVER_COLOR : OPTION_COLOR }}
        uiText={{
          value: option.label,
          fontSize: 24,
          color: Color4.White(),
          textAlign: 'middle-left',
        }}
        onMouseEnter={() => (this.hovered = key)}
        onMouseLeave={() => this.hovered === key && (this.hovered = null)}
        onMouseDown={() => this.choose(option)}
      />
    );
  }

  private renderButton(label: string, key: string, onClick: () => void) {
    return (
      <UiEntity
        uiTransform={{ width: 160, height: 52, borderRadius: 10 }}
        uiBackground={{ color: this.hovered === key ? OPTION_HOVER_COLOR : ACCENT }}
        uiText={{ value: label, fontSize: 24, color: Color4.White(), textAlign: 'middle-center' }}
        onMouseEnter={() => (this.hovered = key)}
        onMouseLeave={() => this.hovered === key && (this.hovered = null)}
        onMouseDown={onClick}
      />
    );
  }
}

/** The scene runtime has no TextDecoder. */
function decodeUtf8(bytes: Uint8Array): string {
  let out = '';
  for (let i = 0; i < bytes.length; ) {
    const byte = bytes[i++];
    let code: number;
    if (byte < 0x80) code = byte;
    else if (byte < 0xe0) code = ((byte & 0x1f) << 6) | (bytes[i++] & 0x3f);
    else if (byte < 0xf0)
      code = ((byte & 0x0f) << 12) | ((bytes[i++] & 0x3f) << 6) | (bytes[i++] & 0x3f);
    else
      code =
        ((byte & 0x07) << 18) |
        ((bytes[i++] & 0x3f) << 12) |
        ((bytes[i++] & 0x3f) << 6) |
        (bytes[i++] & 0x3f);
    out += String.fromCodePoint(code);
  }
  // A byte order mark some editors add would break JSON.parse.
  return out.charCodeAt(0) === 0xfeff ? out.slice(1) : out;
}
