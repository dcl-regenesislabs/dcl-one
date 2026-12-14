import { useCallback } from 'react';
import { withSdk } from '../../../../hoc/withSdk';
import { useVideoPlayerOptions } from '../../../../hooks/sdk/useVideoPlayerOptions';
import { useAssetOptions } from '../../../../hooks/useAssetOptions';
import { Block } from '../../../Block';
import { Container } from '../../../Container';
import { Dropdown, FileUploadField, TextField } from '../../../ui';
import { ACCEPTED_FILE_TYPES } from '../../../ui/FileUploadField/types';
import { isModel, isValidTexture } from './utils';
import {
  type Props,
  Texture,
  TEXTURE_TYPES,
  UI_TEXTURE_TYPE,
  WRAP_MODES,
  FILTER_MODES,
} from './types';

// What a read-only mode selector shows for a mode that the value does not set.
const UNSET_MODE = 'Unset';

const TextureInspector = withSdk<Props>(({ label, texture, files, getInputProps }) => {
  const videoPlayerOptions = useVideoPlayerOptions();

  const getTextureProps = useCallback(
    (key: string) => {
      return getInputProps(`${texture}.${key}`);
    },
    [getInputProps, texture],
  );

  const handleDrop = useCallback(
    (src: string) => {
      const srcInput = getTextureProps('src');
      const value = src;
      srcInput?.onChange &&
        srcInput.onChange({
          target: { value },
        } as React.ChangeEvent<HTMLInputElement>);
    },
    [files, texture, getInputProps],
  );

  const isValid = useCallback(
    (value: string | number | readonly string[]) => {
      return isValidTexture(value, files);
    },
    [files],
  );

  const type = getTextureProps('type');
  const isNone = type.value === Texture.TT_NONE;
  // A uiTexture has no editor: each control is read-only, so no click replaces the value or sets
  // a mode that the value does not have.
  const isUiTexture = type.value === Texture.TT_UI_TEXTURE;

  return (
    <Container
      label={label}
      className={label}
      initialOpen={false}
      border
    >
      <Block>
        <Dropdown
          label="Type"
          options={isUiTexture ? [...TEXTURE_TYPES, UI_TEXTURE_TYPE] : TEXTURE_TYPES}
          {...type}
          disabled={isUiTexture}
        />
      </Block>
      {type.value === Texture.TT_TEXTURE && (
        <NormalTexture
          getTextureProps={getTextureProps}
          handleDrop={handleDrop}
          isValid={isValid}
          files={files}
        />
      )}
      {isUiTexture && (
        <Block>
          <TextField
            label="UI canvas entity"
            disabled
            {...getTextureProps('uiCanvasEntity')}
          />
        </Block>
      )}
      {!isNone && (
        <Block>
          <Dropdown
            label="Wrap mode"
            options={WRAP_MODES}
            {...getTextureProps('wrapMode')}
            disabled={isUiTexture}
            placeholder={isUiTexture ? UNSET_MODE : undefined}
          />
          <Dropdown
            label="Filter mode"
            options={FILTER_MODES}
            {...getTextureProps('filterMode')}
            disabled={isUiTexture}
            placeholder={isUiTexture ? UNSET_MODE : undefined}
          />
        </Block>
      )}
      {type.value === Texture.TT_VIDEO_TEXTURE && videoPlayerOptions.length > 0 ? (
        <Dropdown
          label="Video Source Entity"
          placeholder="Select an entity"
          options={videoPlayerOptions}
          value={getTextureProps('videoPlayerEntity').value}
          searchable
          onChange={getTextureProps('videoPlayerEntity').onChange}
        />
      ) : null}
    </Container>
  );
});

function NormalTexture({
  getTextureProps,
  handleDrop,
  isValid,
  files,
}: {
  getTextureProps: (key: string) => ReturnType<Props['getInputProps']>;
  handleDrop: (src: string) => void;
  isValid: (value: string | number | readonly string[]) => boolean;
  files?: Props['files'];
}) {
  const imageOptions = useAssetOptions(ACCEPTED_FILE_TYPES['image']);
  const src = getTextureProps('src');

  const handleChange = useCallback(
    (event: React.ChangeEvent<HTMLInputElement>) => {
      const value = event.target.value;
      src?.onChange &&
        src.onChange({
          target: { value },
        } as React.ChangeEvent<HTMLInputElement>);
    },
    [files, src],
  );

  return (
    <>
      <Block>
        <FileUploadField
          {...src}
          label="Path"
          accept={ACCEPTED_FILE_TYPES['image']}
          options={imageOptions}
          onDrop={handleDrop}
          onChange={handleChange}
          error={!!src.value && !isValid(src.value)}
          isValidFile={isModel}
          acceptURLs
        />
      </Block>
      <Block label="Offset">
        <TextField
          leftLabel="X"
          type="number"
          {...getTextureProps('offset.x')}
          autoSelect
        />
        <TextField
          leftLabel="Y"
          type="number"
          {...getTextureProps('offset.y')}
          autoSelect
        />
      </Block>
      <Block label="Tiling">
        <TextField
          leftLabel="X"
          type="number"
          {...getTextureProps('tiling.x')}
          autoSelect
        />
        <TextField
          leftLabel="Y"
          type="number"
          {...getTextureProps('tiling.y')}
          autoSelect
        />
      </Block>
    </>
  );
}

export default TextureInspector;
