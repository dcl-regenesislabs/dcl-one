import { getPublishRulesFor } from '../../lib/logic/project-files';

export type PublishRules = {
  /** True when the action brings the files back into the published scene. */
  published: boolean;
  /** The `.dclignore` to save. */
  rules: string;
};

type Options = {
  dclIgnore: string | null;
  selection: readonly string[];
  /** Whether a publish leaves out `rule` (a path, or a folder with a trailing `/`). */
  isUnpublished: (rule: string) => boolean;
  /** The `.dclignore` form of `path`, or undefined when its state can't be edited. */
  toRule: (path: string) => string | undefined;
};

/**
 * Answers, for any row of the Local Assets panel, the `.dclignore` that its "Leave out / Include
 * when publishing" menu item would save, or undefined when no edit can change it. A row of a
 * multiple selection acts on the whole selection, as the other menu actions do.
 *
 * Every row and tile asks while it renders, so the answers are kept: the selection's rules are
 * worked out once for each direction, and a row outside it once, until the next lookup is made
 * (a new selection, `.dclignore` or tree).
 */
export function createPublishRulesLookup({
  dclIgnore,
  selection,
  isUnpublished,
  toRule,
}: Options): (path: string) => PublishRules | undefined {
  const selected = new Set(selection);
  const forSelection = new Map<boolean, PublishRules | null>();
  const forPath = new Map<string, PublishRules | null>();

  const work = (rules: string[], published: boolean): PublishRules | null => {
    const content = getPublishRulesFor(dclIgnore, rules, published);
    return content === null ? null : { published, rules: content };
  };

  return path => {
    const rule = toRule(path);
    if (rule === undefined) return undefined;
    const published = isUnpublished(rule);
    if (selection.length > 1 && selected.has(path)) {
      if (!forSelection.has(published)) {
        const rules = selection.map(toRule).filter((each): each is string => each !== undefined);
        forSelection.set(published, work(rules, published));
      }
      return forSelection.get(published) ?? undefined;
    }
    if (!forPath.has(path)) forPath.set(path, work([rule], published));
    return forPath.get(path) ?? undefined;
  };
}
