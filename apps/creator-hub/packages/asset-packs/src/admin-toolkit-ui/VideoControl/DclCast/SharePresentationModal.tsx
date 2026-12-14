import ReactEcs, { Label, UiEntity } from '@dcl/react-ecs';
import { Modal } from '../../Modal';
import { Button } from '../../Button';
import { activeCast, castGeneration, castState, refusal, sendCast } from '../../cast';
import { TYPE } from '../../theme';
import { TextField } from '../../Primitives';
import { getDclCastColors } from './styles';

const PRESENT = ['present', 'slides'];

const SharePresentationModal = ({
  onClose,
}: {
  onClose: () => void;
  /** @deprecated Not read: the Cast state holds the key. */
  streamingKey?: string;
}) => {
  const colors = getDclCastColors();
  const [url, setUrl] = ReactEcs.useState('');
  const [sent, setSent] = ReactEcs.useState(false);
  const [started, setStarted] = ReactEcs.useState(false);
  const [empty, setEmpty] = ReactEcs.useState(false);
  const attachGen = castGeneration();
  const following = castState();
  const isLoading = following?.tag === 'following' && PRESENT.includes(following.write?.of ?? '');
  const busy = following?.tag !== 'following' || Boolean(following.write);
  // The Cast state keeps one refusal, and a later failure of another request replaces it. The
  // refusal of this share stays until the admin types or shares again.
  const [failed, setFailed] = ReactEcs.useState('');
  const refused = sent ? refusal(following, PRESENT) : '';
  ReactEcs.useEffect(() => {
    if (refused) setFailed(refused);
  }, [refused]);
  const error = empty ? 'Please enter a URL' : refused || failed;

  // Close only after a `present`/`slides` write was observed in flight and settled without error.
  ReactEcs.useEffect(() => {
    if (sent && started && !isLoading && !error) onClose();
  }, [sent, started, isLoading, error]);

  const handleShare = () => {
    const trimmed = url.trim();
    setEmpty(!trimmed);
    if (!trimmed) return;
    const live = activeCast(attachGen);
    if (!live || live.write) return;
    setFailed('');
    sendCast({ do: 'present', file: trimmed });
    const after = activeCast(attachGen);
    setStarted(after?.tag === 'following' && PRESENT.includes(after.write?.of ?? ''));
    setSent(true);
  };

  return (
    <Modal
      id="share-presentation"
      title="Share Presentation"
      onClose={onClose}
      width={480}
    >
      <UiEntity
        uiTransform={{
          flexDirection: 'column',
          width: '100%',
          margin: { top: 16 },
        }}
      >
        <Label
          value="Paste a URL to a PDF or PPTX file"
          fontSize={TYPE.body}
          color={colors.lightGray}
          uiTransform={{ margin: { bottom: 8 } }}
        />
        <TextField
          onChange={value => {
            setEmpty(false);
            setFailed('');
            setSent(false);
            setStarted(false);
            setUrl(value);
          }}
          value={url}
          placeholder="https://example.com/slides.pdf"
          invalid={!!error}
          uiTransform={{ width: '100%' }}
        />
        {!!error && (
          <Label
            value={error}
            fontSize={TYPE.caption}
            color={colors.danger}
            uiTransform={{ margin: { top: 8 } }}
          />
        )}
        <UiEntity
          uiTransform={{
            flexDirection: 'row',
            justifyContent: 'flex-end',
            width: '100%',
            margin: { top: 16 },
          }}
        >
          <Button
            id="share_presentation_cancel"
            value="<b>Cancel</b>"
            variant="secondary"
            fontSize={TYPE.button}
            color={colors.white}
            uiTransform={{
              height: 42,
              padding: { left: 16, right: 16 },
              margin: { right: 8 },
            }}
            onMouseDown={onClose}
          />
          <Button
            id="share_presentation_submit"
            value={isLoading ? '<b>Sharing...</b>' : '<b>Share</b>'}
            fontSize={TYPE.button}
            disabled={busy}
            uiTransform={{
              height: 42,
              padding: { left: 16, right: 16 },
            }}
            onMouseDown={handleShare}
          />
        </UiEntity>
      </UiEntity>
    </Modal>
  );
};

export default SharePresentationModal;
