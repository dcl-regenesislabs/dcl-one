import { getRandomMnemonic, invalidFileMessage, nouns, adjectives } from './utils';

describe('getRandomMnemonic', () => {
  it('should return a string with a random adjective and noun', () => {
    const mnemonic = getRandomMnemonic();
    const [adjective, noun] = mnemonic.split('-');

    expect(adjectives).toContain(adjective);
    expect(nouns).toContain(noun);
  });

  it('should return a valid mnemonic', () => {
    const mnemonic = getRandomMnemonic();
    const parts = mnemonic.split('-');

    expect(parts.length).toBe(2);
    expect(adjectives).toContain(parts[0]);
    expect(nouns).toContain(parts[1]);
  });
});

describe('invalidFileMessage', () => {
  it('names the types a field takes when it takes a few', () => {
    expect(invalidFileMessage('model.glb', ['.png', '.jpg', '.jpeg'])).toBe(
      "model.glb can't be used here. Use PNG, JPG or JPEG files.",
    );
    expect(invalidFileMessage('song.mp3', ['.mp4'])).toBe(
      "song.mp3 can't be used here. Use MP4 files.",
    );
  });

  it('names no types when a field takes many', () => {
    expect(invalidFileMessage('notes.txt', ['.glb', '.gltf', '.png', '.jpg', '.mp3'])).toBe(
      "notes.txt can't be used in this field.",
    );
  });
});
