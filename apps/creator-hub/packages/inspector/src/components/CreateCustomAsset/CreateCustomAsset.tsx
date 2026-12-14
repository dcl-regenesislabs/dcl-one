import React, { useCallback, useState, useEffect } from 'react';
import { Container } from '../Container';
import { TextField } from '../ui/TextField';
import { Button } from '../Button';
import { LoadingSpinner } from '../Loading';
import { useAppDispatch, useAppSelector } from '../../redux/hooks';
import { selectAssetsTab } from '../../redux/ui';
import { AssetsTab } from '../../redux/ui/types';
import {
  ErrorType,
  clearStagedCustomAsset,
  createCustomAsset,
  error,
  getDataLayerInterface,
  selectStagedCustomAsset,
} from '../../redux/data-layer';
import { getResourcesFromModels } from '../../lib/babylon/decentraland/get-resources';
import { useSdk } from '../../hooks/sdk/useSdk';
import { AssetPreview } from '../AssetPreview';
import CustomAssetIcon from '../Icons/CustomAsset';

import './CreateCustomAsset.css';

const CreateCustomAsset: React.FC = () => {
  const dispatch = useAppDispatch();
  const sdk = useSdk();
  const stagedCustomAsset = useAppSelector(selectStagedCustomAsset);
  const [name, setName] = useState(() => {
    if (!stagedCustomAsset) return '';
    return stagedCustomAsset.initialName;
  });
  const [thumbnail, setThumbnail] = useState<string | null>(null);
  const [previewFile, setPreviewFile] = useState<File | null>(null);
  const [resources, setResources] = useState<File[] | null>(null);
  const [isGeneratingThumbnail, setIsGeneratingThumbnail] = useState(true);

  useEffect(() => {
    const loadPreviewFile = async () => {
      if (!sdk || !stagedCustomAsset) return;
      try {
        const asset = sdk.operations.createCustomAsset(stagedCustomAsset.entities);
        if (!asset) return;

        const modelFile = asset.resources.find(
          path => path.toLowerCase().endsWith('.glb') || path.toLowerCase().endsWith('.gltf'),
        );
        if (!modelFile) return;

        const dataLayer = getDataLayerInterface();
        if (!dataLayer) return;
        const { content } = await dataLayer.getFile({ path: modelFile });
        const resourcesFromModel = await getResourcesFromModels([modelFile]);
        const files: File[] = await Promise.all(
          resourcesFromModel.map(async path => {
            const { content } = await dataLayer.getFile({ path });
            return new File([content as BlobPart], path.split('/').pop() || 'model', {
              type: 'model/gltf-binary',
            });
          }),
        );
        setPreviewFile(
          new File([content as BlobPart], modelFile.split('/').pop() || 'model', {
            type: 'model/gltf-binary',
          }),
        );
        setResources(files);
      } catch (e) {
        console.error('Failed to load preview file:', e);
      }
    };
    void loadPreviewFile();
  }, [sdk, stagedCustomAsset]);

  const handleNameChange = useCallback((event: React.ChangeEvent<HTMLInputElement>) => {
    setName(event.target.value);
  }, []);

  const handleCreate = useCallback(() => {
    if (!sdk || !stagedCustomAsset) return;
    let asset: ReturnType<typeof sdk.operations.createCustomAsset>;
    try {
      asset = sdk.operations.createCustomAsset(stagedCustomAsset.entities);
    } catch (e) {
      console.error('[create-custom-asset] Failed to build custom item:', e);
      dispatch(error({ error: ErrorType.CreateCustomAsset }));
      return;
    }
    dispatch(createCustomAsset({ ...asset, name, thumbnail: thumbnail || undefined }));
    dispatch(selectAssetsTab({ tab: AssetsTab.CustomAssets }));
  }, [dispatch, sdk, stagedCustomAsset, name, thumbnail]);

  const handleCancel = useCallback(() => {
    dispatch(clearStagedCustomAsset());
    if (stagedCustomAsset) {
      dispatch(selectAssetsTab({ tab: stagedCustomAsset.previousTab }));
    }
  }, [dispatch, stagedCustomAsset]);

  const handleKeyDown = useCallback(
    (event: React.KeyboardEvent<HTMLInputElement>) => {
      if (event.key === 'Enter') {
        event.preventDefault();
        handleCreate();
      } else if (event.key === 'Escape') {
        event.preventDefault();
        handleCancel();
      }
    },
    [handleCreate, handleCancel],
  );

  const handleScreenshot = useCallback((value?: string) => {
    setIsGeneratingThumbnail(false);
    setThumbnail(value ?? null);
  }, []);

  if (!stagedCustomAsset) return null;

  return (
    <div className="CreateCustomAsset">
      <Container>
        <div className="file-container">
          {previewFile && resources !== null ? (
            <div className="preview-container">
              {isGeneratingThumbnail ? (
                <div className="loader-container">
                  <LoadingSpinner size="small" />
                </div>
              ) : thumbnail ? (
                <div
                  className="thumbnail"
                  style={{ backgroundImage: `url(${thumbnail})` }}
                ></div>
              ) : (
                <CustomAssetIcon />
              )}
              <AssetPreview
                value={previewFile}
                resources={resources}
                onScreenshot={handleScreenshot}
              />
            </div>
          ) : (
            <CustomAssetIcon />
          )}
          <div className="column">
            <TextField
              size="large"
              label="Item name"
              autoSelect
              autoFocus
              value={name}
              onChange={handleNameChange}
              onKeyDown={handleKeyDown}
            />
            <div className="button-container">
              <Button
                variant="primary"
                size="lg"
                onClick={handleCreate}
              >
                Create
              </Button>
              <Button
                variant="secondary"
                size="lg"
                onClick={handleCancel}
              >
                Cancel
              </Button>
            </div>
          </div>
        </div>
      </Container>
    </div>
  );
};

export default CreateCustomAsset;
