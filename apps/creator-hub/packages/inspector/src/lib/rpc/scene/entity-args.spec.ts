import { MAX_ENTITY_NAME_LENGTH, requireEntityName } from './entity-args';

describe('requireEntityName', () => {
  describe('when the name is ordinary text', () => {
    it.each(['Front Door', 'C++', 'Lamp (1)', 'Árbol_2', 'x'.repeat(MAX_ENTITY_NAME_LENGTH)])(
      'should accept %s',
      name => {
        expect(requireEntityName(name)).toBe(name);
      },
    );
  });

  describe('when the name holds a character that could end a string literal or a line', () => {
    it.each([
      ['a double quote', 'Sign "Welcome"'],
      ['a backslash', 'back\\slash'],
      ['a NUL', 'a\u0000b'],
      ['a line feed', 'a\nb'],
      ['a carriage return', 'a\rb'],
      ['U+001F', 'a\u001fb'],
      ['DEL (U+007F)', 'a\u007fb'],
      ['a line separator (U+2028)', 'a b'],
      ['a paragraph separator (U+2029)', 'a b'],
    ])('should refuse %s', (_case, name) => {
      expect(() => requireEntityName(name)).toThrow(
        'A name cannot hold ", \\, control characters, U+2028 or U+2029.',
      );
    });
  });

  describe('when the name is longer than the limit', () => {
    it('should refuse it, giving its length', () => {
      expect(() => requireEntityName('x'.repeat(MAX_ENTITY_NAME_LENGTH + 1))).toThrow(
        `The name has ${MAX_ENTITY_NAME_LENGTH + 1} characters; a name holds at most ${MAX_ENTITY_NAME_LENGTH}.`,
      );
    });
  });
});
