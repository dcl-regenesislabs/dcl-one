import React, { useCallback, useEffect, useMemo, useState } from 'react';

import { type Entity } from '@dcl/ecs';
import { EditorHexagon, GeneralAdd, GeneralDelete, GeneralEdit } from '@dcl/one-ui';

import { type WithSdkProps, withSdk } from '../../../hoc/withSdk';
import { useChange } from '../../../hooks/sdk/useChange';
import { isRoot, useEntityComponent } from '../../../hooks/sdk/useEntityComponent';
import { CAMERA, PLAYER, ROOT } from '../../../lib/sdk/tree';
import { type SdkContextEvents, type SdkContextValue } from '../../../lib/sdk/context';
import { getAssetByModel } from '../../../lib/logic/catalog';
import { analytics, Event } from '../../../lib/logic/analytics';
import { useAppSelector } from '../../../redux/hooks';
import { selectCustomAssets } from '../../../redux/app';

import { Edit as EditInput } from '../../Tree/Edit';
import CustomAssetIcon from '../../Icons/CustomAsset';
import { Dropdown } from '../../ui';

import MoreOptionsMenu from '../MoreOptionsMenu';
import { TagsInspector } from '../TagsInspector';

import { getComponentConfig } from './utils';
import type { ComponentOption, ComponentRules, TooltipConfig } from './types';

import './EntityHeader.css';

export const getLabel = (sdk: SdkContextValue, entity: Entity) => {
  const nameComponent = sdk.components.Name.getOrNull(entity);
  switch (entity) {
    case ROOT:
      return 'Scene';
    case PLAYER:
      return 'Player';
    case CAMERA:
      return 'Camera';
    default:
      return nameComponent && nameComponent.value.length > 0
        ? nameComponent.value
        : entity
          ? entity.toString()
          : 'Unknown';
  }
};

export default React.memo(
  withSdk<WithSdkProps & { entity: Entity }>(({ sdk, entity }) => {
    const { addComponent, getAvailableComponents } = useEntityComponent();
    const [label, setLabel] = useState<string | null>();
    const [editMode, setEditMode] = useState(false);
    const [instanceOf, setInstanceOf] = useState<string | null>(null);
    const customAssets = useAppSelector(selectCustomAssets);

    useEffect(() => {
      setLabel(getLabel(sdk, entity));
    }, [sdk, entity]);

    useEffect(() => {
      const customAssetId = sdk.components.CustomAsset.getOrNull(entity)?.assetId || null;
      const customAsset = customAssets.find(asset => asset.id === customAssetId);
      setInstanceOf(customAsset?.name || null);
    }, [customAssets, sdk, entity]);

    const handleUpdate = (event: SdkContextEvents['change']) => {
      if (event.entity === entity && event.component === sdk.components.Name) {
        setLabel(getLabel(sdk, entity));
      }
    };

    useChange(handleUpdate, [entity]);

    const handleAddComponent = useCallback(
      (componentId: number, componentName: string) => {
        addComponent(entity, componentId);
        const { src: gltfSrc } = sdk.components.GltfContainer.getOrNull(entity) ?? { src: '' };
        const asset = getAssetByModel(gltfSrc);
        analytics.track(Event.ADD_COMPONENT, {
          componentName: componentName,
          itemId: asset?.id,
          itemPath: gltfSrc,
        });
      },
      [entity],
    );

    const availableComponents = getAvailableComponents(entity);

    const handleClickAddComponent = useCallback(
      (componentId: number, componentName: string) => {
        handleAddComponent(componentId, componentName);
      },
      [handleAddComponent],
    );

    const componentOptions = useMemo(() => {
      const attachedComponents = new Set(
        availableComponents.filter(c => c.isOnEntity).map(c => c.id),
      );

      const createOption = (
        component: { componentId: number; componentName: string },
        label: string,
        config: TooltipConfig,
        rules: ComponentRules = {},
      ): ComponentOption => ({
        id: component.componentId,
        value: label,
        onClick: () => handleClickAddComponent(component.componentId, component.componentName),
        ...getComponentConfig(
          component.componentId,
          config,
          rules,
          attachedComponents,
          availableComponents,
        ),
      });

      // The Player takes only the components a scene can write to every visitor's avatar.
      if (entity === PLAYER) {
        return [
          { header: 'Player' },
          createOption(sdk.components.AvatarShape, 'Avatar Shape', {
            description:
              "Changes how each visitor's avatar looks while they are in this scene: body, colours and wearables. Only they see it, and fields you leave unset keep their own look.",
            link: 'https://docs.decentraland.org/creator/sdk7/interactivity/avatars/scene-wearables/',
          }),
          createOption(sdk.components.AvatarLocomotionSettings, 'Locomotion Settings', {
            description:
              'Changes how fast the player walks, jogs and runs, how high they jump and how they glide while they are in this scene. Fields you leave empty keep the default.',
            link: 'https://docs.decentraland.org/creator/sdk7/interactivity/avatars/locomotion/',
          }),
          createOption(sdk.components.InputModifier, 'Input Modifier', {
            description:
              'Freezes the player, or stops them from walking, running, jumping, gliding or emoting, while they are in this scene.',
            link: 'https://docs.decentraland.org/creator/sdk7/interactivity/avatars/locomotion/#restrict-locomotion',
          }),
        ];
      }

      const options: ComponentOption[] = [
        { header: '3D Content' },
        createOption(
          sdk.components.GltfContainer,
          'GLTF',
          {
            description:
              "The GLTF assigns a 3D model file for the item's visible shape. It also handles collisions, to make an item clickable or block the player from walking through it.",
          },
          {
            conflictsWith: [sdk.components.NftShape.componentId],
          },
        ),
        createOption(
          sdk.components.Placeholder,
          'Placeholder',
          {
            description:
              'Assigns a 3D model to visualize this entity in the editor. Has no effect when the scene runs. Not counted in scene metrics.',
          },
          {
            conflictsWith: [
              sdk.components.GltfContainer.componentId,
              sdk.components.NftShape.componentId,
              sdk.components.MeshRenderer.componentId,
            ],
          },
        ),
        createOption(sdk.components.Material, 'Material', {
          description:
            'Material determines the visual appearance of an object. It defines properties such as color, texture, and transparency',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/materials',
        }),
        createOption(
          sdk.components.VisibilityComponent,
          'Visibility',
          {
            description:
              'Visibility controls whether an object is visible or not to the player. Items marked as invisible are shown on the editor, but not to players running the scene.',
          },
          {
            requires: [
              [sdk.components.GltfContainer.componentId, sdk.components.MeshRenderer.componentId],
            ],
          },
        ),
        createOption(
          sdk.components.MeshRenderer,
          'Mesh Renderer',
          {
            description:
              'Use MeshRenderer to assign a primitive 3D shape to the item. Instead of using a 3D file from GLTF, assign a simple cube, plane, sphere, or cylinder. These shapes can be used together with Materials',
            link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/shape-components',
          },
          {
            conflictsWith: [sdk.components.NftShape.componentId],
          },
        ),
        createOption(sdk.components.GltfNodeModifiers, 'Swap material', {
          description:
            'Override materials from a GLTF 3D model. Dissable shadows, replace the texture or color or other properties. Apply to all the model or specific nodes.',
          link: 'https://docs.decentraland.org/creator/3d-modeling-and-animations/materials#override-gltf-materials',
        }),
        createOption(sdk.components.LightSource, 'Light Source', {
          description:
            'Add a light source. Can be point (in all directions) or spot light (in a specific direction).',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/lights',
        }),
        createOption(sdk.components.ParticleSystem, 'Particle System', {
          description:
            'Create dynamic visual effects by emitting and animating particles. Use for fire, smoke, rain, sparks, magic auras, and more.',
        }),
        createOption(sdk.components.VirtualCamera, 'Virtual Camera', {
          description:
            'Momentarily replace the default camera with a virtual camera on the position of this entity.',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/camera#using-virtual-cameras',
        }),
        createOption(sdk.components.AvatarModifierArea, 'Avatar Modifier Area', {
          description:
            "Changes how avatars behave or appear for players inside a region centered on this entity. The entity's scale sets the size of the region, and effects revert when players walk out.",
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/interactivity/player-avatar#avatar-modifier-areas',
        }),
        createOption(sdk.components.CameraModeArea, 'Camera Modifier Area', {
          description:
            "Forces the player's camera into first or third person inside a region centered on this entity. The entity's scale sets the size of the region, and the previous camera mode is restored when players walk out.",
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/camera#1st-and-3rd-person-camera-modes',
        }),
        createOption(sdk.components.MeshCollider, 'Mesh Collider', {
          description:
            'MeshCollider defines the collision properties of an item, based on its invisible collision geometry. Collisions serve to make an item clickable or to block the player from walking through an item',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/colliders',
        }),
        createOption(sdk.components.Animator, 'Animator', {
          description:
            'Animator controls the playback of animations for 3D models. Use it to play, stop, or loop animations on entities with GLTF models that contain animation data.',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/3d-model-animations',
        }),
        createOption(sdk.components.Tween, 'Tween', {
          description:
            'Animates entities by smoothly transitioning their position, rotation, or scale over time. Configure start and end positions, duration, easing functions, and looping behavior.',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/move-entities',
        }),
        createOption(
          sdk.components.NftShape,
          'Nft Shape',
          {
            description: 'NftShape displays an image, gif, or video NFT as a framed picture',
            link: 'https://docs.decentraland.org/creator/scenes-sdk7/media/display-a-certified-nft',
          },
          {
            conflictsWith: [
              sdk.components.GltfContainer.componentId,
              sdk.components.MeshRenderer.componentId,
              sdk.components.TextShape.componentId,
            ],
          },
        ),
        createOption(sdk.components.Billboard, 'Billboard', {
          description:
            'Make an entity automatically reorient its rotation to always face the camera, as in retro 3D games that used 2D sprites.',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/entity-positioning#face-the-player',
        }),
        createOption(sdk.components.AvatarShape, 'Avatar Shape (NPC)', {
          description:
            'Draws an avatar on this entity, for example an NPC. Set its name, body, colours and wearables, from the scene, the base avatars or the catalog.',
          link: 'https://docs.decentraland.org/creator/sdk7/interactivity/avatars/npc-avatars/',
        }),
        createOption(sdk.components.AvatarAttach, 'Avatar Attach', {
          description:
            'Repositions an Entity to maintain the same position and rotation relative to an avatar anchor point. Entities with this component are not rendered in the canvas. Note: The Transform component is ignored - nest the item under a parent to offset from the anchor point.',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/entity-positioning#attach-an-entity-to-an-avatar',
        }),
        { header: 'Interaction' },
        createOption(sdk.components.States, 'States', {
          description:
            'States specify the status of entities. Use triggers to check or change states, and set actions accordingly.',
          link: 'https://docs.decentraland.org/creator/scene-editor/interactivity/states-and-conditions#states',
        }),
        createOption(sdk.components.Triggers, 'Triggers', {
          description:
            'Triggers activate actions based on player interactions like clicks, entering/exiting areas, or global events like "on spawn".',
          link: 'https://docs.decentraland.org/creator/scene-editor/interactivity/smart-items-advanced#interactions-between-items',
        }),
        createOption(sdk.components.Actions, 'Actions', {
          description:
            'Actions list the capabilities of entities, from playing animations to changing visibility. Customize or add new actions, which are activated by triggers.',
          link: 'https://docs.decentraland.org/creator/scene-editor/interactivity/smart-items-advanced#actions',
        }),
        createOption(sdk.components.AudioSource, 'Audio Source', {
          description:
            'AudioSource enables the playback of sound in your scene. The item emits sound that originates from its location, from an .mp3 file in your scene project',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/sounds',
        }),
        createOption(
          sdk.components.TextShape,
          'Text Shape',
          {
            description: 'Use TextShape to display text in the 3D space',
            link: 'https://docs.decentraland.org/creator/scenes-sdk7/3d-content-essentials/text',
          },
          {
            conflictsWith: [sdk.components.NftShape.componentId],
          },
        ),
        createOption(sdk.components.PointerEvents, 'Pointer Events', {
          description:
            'Use PointerEvents to configure the hints shown to players when they hover the cursor over the item. Change the text, the button, the max distance, etc',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/interactivity/button-events/click-events',
        }),
        createOption(sdk.components.VideoPlayer, 'Video Player', {
          description: 'VideoPlayer plays a video file in your scene',
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/media/video-playing',
        }),
        createOption(sdk.components.Script, 'Script', {
          description:
            'Write code that is linked to the entity. Scripts can handle initialization and per-frame updates.',
          // link: 'https://docs.decentraland.org/creator/scene-editor/extend-with-code/scripts/',
        }),
        createOption(sdk.components.SyncComponents, 'Multiplayer', {
          description:
            "Decentraland runs scenes locally. Players can see each other, but each player interacts with the environment independently. Changes in the environment aren't shared between players by default. Add a Multiplayer component to make the changes in an entity shared between players.",
          link: 'https://docs.decentraland.org/creator/scenes-sdk7/networking/serverless-multiplayer',
        }),
        createOption(sdk.components.Counter, 'Counter', {
          description:
            'Counter tracks numerical values that change based on player actions. Use it for conditional logic and to trigger actions when reaching certain values.',
          link: 'https://docs.decentraland.org/creator/scene-editor/interactivity/states-and-conditions#counter',
        }),
        createOption(
          sdk.components.CounterBar,
          'Counter Bar',
          {
            description:
              'CounterBar creates a visual bar representation of a Counter component. Display the counter value as a colored bar that fills or empties based on the counter value relative to a maximum value.',
            link: 'https://docs.decentraland.org/creator/scene-editor/interactivity/states-and-conditions#counter',
          },
          {
            requires: [sdk.components.Counter.componentId],
          },
        ),
      ];

      const optionIds = options.reduce((set, option) => {
        if (!option.header && option.id) {
          set.add(option.id);
        }
        return set;
      }, new Set<number>());

      if (availableComponents.some(component => !optionIds.has(component.id))) {
        options.push({ header: 'Other' });
        for (const component of availableComponents) {
          if (!optionIds.has(component.id)) {
            options.push({
              id: component.id,
              value: component.name,
              onClick: () => handleClickAddComponent(component.id, component.name),
              ...getComponentConfig(
                component.id,
                { description: `${component.name} component` },
                {},
                attachedComponents,
                availableComponents,
              ),
            });
          }
        }
      }

      return options;
    }, [sdk, entity, availableComponents, handleClickAddComponent]);

    const quitEditMode = useCallback(() => setEditMode(false), []);
    const enterEditMode = useCallback(() => setEditMode(true), []);

    const handleRenameEntity = useCallback(
      async (value: string) => {
        if (isRoot(entity)) return;
        const { Name } = sdk.components;
        sdk.operations.updateValue(Name, entity, { value });
        await sdk.operations.dispatch();
        quitEditMode();
      },
      [entity, sdk],
    );

    const handleRemoveEntity = useCallback(async () => {
      sdk.operations.removeEntity(entity);
      await sdk.operations.dispatch();
    }, [entity, sdk]);

    const showAddComponent =
      componentOptions.some(option => !option.header) && (!isRoot(entity) || entity === PLAYER);
    const showTypeIcon = !isRoot(entity) && entity !== PLAYER && entity !== CAMERA;

    return (
      <div className="EntityHeader">
        <div className="TitleWrapper">
          {showTypeIcon ? (
            <span
              className="TypeIcon"
              aria-hidden
            >
              {instanceOf ? (
                <CustomAssetIcon />
              ) : (
                // The glyph sits in the middle of a 24px box; crop the box so it fills 16px.
                <EditorHexagon
                  size={16}
                  viewBox="5 5 14 14"
                />
              )}
            </span>
          ) : null}
          <div className="Title">
            {!editMode ? (
              <>{label}</>
            ) : typeof label === 'string' ? (
              <div className="EditTitleWrapper">
                <EditInput
                  value={label}
                  onCancel={quitEditMode}
                  onSubmit={handleRenameEntity}
                />
                <span className="EditHint">Enter to accept, Esc to cancel</span>
              </div>
            ) : null}
          </div>
          <div className="RightContent">
            {!isRoot(entity) ? (
              <MoreOptionsMenu
                className="EntityHeaderMenu"
                options={[
                  {
                    label: 'Rename Entity',
                    leftIcon: (
                      <GeneralEdit
                        size="1em"
                        aria-hidden
                      />
                    ),
                    onClick: () => enterEditMode(),
                  },
                  {
                    label: 'Delete Entity',
                    leftIcon: (
                      <GeneralDelete
                        size="1em"
                        aria-hidden
                      />
                    ),
                    onClick: () => void handleRemoveEntity(),
                  },
                ]}
              />
            ) : null}
          </div>
        </div>
        {!isRoot(entity) && instanceOf ? (
          <div className="customItemContainer">
            <span className="InstanceLabel">Instance of:</span>
            <span className="Chip">
              <CustomAssetIcon />
              <span className="ChipName">{instanceOf}</span>
            </span>
          </div>
        ) : null}
        {showAddComponent ? (
          <div className="AddComponentRow">
            <Dropdown
              className="AddComponent"
              aria-label="Add component"
              menuAlign="right"
              options={componentOptions}
              trigger={
                <div className="AddComponentTrigger">
                  <GeneralAdd
                    size={12}
                    aria-hidden
                  />
                  <span>Add Component</span>
                </div>
              }
            />
          </div>
        ) : null}
        {!isRoot(entity) && <TagsInspector entities={[entity]} />}
      </div>
    );
  }),
);
