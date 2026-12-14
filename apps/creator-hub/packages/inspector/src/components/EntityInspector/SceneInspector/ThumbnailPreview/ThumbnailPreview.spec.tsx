import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ThumbnailInfo, ThumbnailPreview } from './ThumbnailPreview';

const assetUrl = vi.hoisted(() => ({ value: undefined as string | undefined }));

vi.mock('../../../../hooks/useAssetUrl', () => ({
  useAssetUrl: () => assetUrl.value,
}));

vi.mock('../../../ui/InfoTooltip', () => ({
  InfoTooltip: ({ text }: { text: string }) => <span data-testid="tooltip">{text}</span>,
}));

function loadImage(width: number, height: number) {
  const img = screen.getByRole('img');
  Object.defineProperty(img, 'naturalWidth', { value: width, configurable: true });
  Object.defineProperty(img, 'naturalHeight', { value: height, configurable: true });
  fireEvent.load(img);
}

describe('ThumbnailPreview', () => {
  afterEach(() => {
    cleanup();
    assetUrl.value = undefined;
  });

  describe('ThumbnailInfo', () => {
    it('should give the format guidance', () => {
      render(<ThumbnailInfo dimensions={null} />);

      expect(screen.getByTestId('tooltip').textContent).toContain('16:9');
      expect(screen.getByTestId('tooltip').textContent).toContain('1920×1080');
    });

    it("should add the current image's size when there is one", () => {
      render(<ThumbnailInfo dimensions={{ width: 1280, height: 720 }} />);

      expect(screen.getByTestId('tooltip').textContent).toContain('This image is 1280 × 720px.');
    });
  });

  describe('when no thumbnail is set', () => {
    it('should render no image and report no size', () => {
      const onDimensionsChange = vi.fn();
      render(
        <ThumbnailPreview
          path=""
          onDimensionsChange={onDimensionsChange}
        />,
      );

      expect(screen.queryByRole('img')).toBeNull();
      expect(onDimensionsChange).toHaveBeenLastCalledWith(null);
    });

    it('should show the recommended format under the frame and no current size', () => {
      const { container } = render(<ThumbnailPreview path="" />);

      const caption = container.querySelector('.ThumbnailPreviewCaption');
      expect(caption?.textContent).toBe('16:9, ideally 1920×1080px');
    });
  });

  describe('when a thumbnail is set', () => {
    beforeEach(() => {
      assetUrl.value = 'blob:thumbnail';
    });

    it('should render the resolved image', () => {
      render(<ThumbnailPreview path="assets/scene/thumbnail.png" />);

      expect(screen.getByRole('img').getAttribute('src')).toBe('blob:thumbnail');
    });

    describe('and it is the recommended size', () => {
      it('should report its dimensions and show the crop overlays and no warning', () => {
        const onDimensionsChange = vi.fn();
        const { container } = render(
          <ThumbnailPreview
            path="assets/scene/thumbnail.png"
            onDimensionsChange={onDimensionsChange}
          />,
        );
        loadImage(1920, 1080);

        expect(onDimensionsChange).toHaveBeenLastCalledWith({ width: 1920, height: 1080 });
        expect(container.querySelectorAll('.ThumbnailCrop')).toHaveLength(2);
        expect(container.querySelector('.Message.warning')).toBeNull();
      });

      it('should show its size beside the recommended format', () => {
        const { container } = render(<ThumbnailPreview path="assets/scene/thumbnail.png" />);
        loadImage(1920, 1080);

        expect(container.querySelector('.ThumbnailPreviewCaption')?.textContent).toContain(
          '16:9, ideally 1920×1080px',
        );
        expect(screen.getByText('Current: 1920 × 1080px')).toBeTruthy();
      });
    });

    describe('and it is not 16:9', () => {
      it('should warn that it may be stretched', () => {
        const { container } = render(<ThumbnailPreview path="assets/scene/thumbnail.png" />);
        loadImage(1080, 1080);

        expect(container.querySelector('.Message.warning')?.textContent).toContain('1080×1080');
      });
    });

    describe('and the file is not a png or jpg', () => {
      it('should warn about the format', () => {
        const { container } = render(<ThumbnailPreview path="assets/scene/thumbnail.gif" />);

        expect(container.querySelector('.Message.warning')?.textContent).toContain('.png');
      });
    });

    describe('and the image fails to load', () => {
      it('should report it instead of the dimensions', () => {
        const { container } = render(<ThumbnailPreview path="assets/scene/thumbnail.png" />);
        fireEvent.error(screen.getByRole('img'));

        expect(container.querySelector('.Message.warning')?.textContent).toContain('could not');
        expect(container.querySelectorAll('.ThumbnailCrop')).toHaveLength(0);
        expect(container.querySelector('.ThumbnailPreviewDimensions')).toBeNull();
      });
    });
  });
});
