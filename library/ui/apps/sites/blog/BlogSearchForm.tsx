import { useEffect, useId, useRef, useState, type KeyboardEvent, type MouseEvent } from 'react'
import { useSearchOptions } from '../../../components/SearchBar/useSearchOptions'
import { GeneralSearch } from '../../../foundations/icons/general'
import { BlogForm, BlogLink } from './BlogRouting'
import { ResultsBlogEntry } from '../../../components/ResultsBlogEntry/ResultsBlogEntry'
import {
  BLOG_QUERY_MAX,
  BLOG_QUERY_MIN,
  BLOG_SEARCH,
  blogSearchHref,
  type BlogSearchSuggestions
} from './blogModel'
import styles from './BlogSearchForm.module.css'

export type BlogSearchFormProps = {
  /** `bar` sits in the tabs menu; `outline` is the full-width mobile field. */
  variant: 'bar' | 'outline'
  query: string
  preview?: {
    onQueryChange: (query: string) => void
    suggestions: BlogSearchSuggestions | null
    loading: boolean
    failed: boolean
  }
}

function keepInputFocus(event: MouseEvent<HTMLAnchorElement>) {
  if (event.button === 0) event.preventDefault()
}

/** A GET form with an optional live preview supplied by the host. */
export function BlogSearchForm({ variant, query, preview }: BlogSearchFormProps) {
  const id = useId()
  const form = useRef<HTMLFormElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const [lastQuery, setLastQuery] = useState(query)
  const [draft, setDraft] = useState(query)
  const [showPreview, setShowPreview] = useState(false)
  const updateQuery = preview?.onQueryChange

  const current = draft.trim()
  const suggestions =
    preview?.suggestions?.query.toLowerCase() === current.toLowerCase() ? preview.suggestions : null
  const posts = suggestions?.posts ?? []
  const more = !!suggestions && suggestions.total > posts.length
  const count = posts.length + Number(more)
  const options = useSearchOptions(count)
  const { listId, active, reset } = options
  if (query !== lastQuery) {
    setLastQuery(query)
    setDraft(query)
    setShowPreview(false)
    reset()
  }

  useEffect(() => {
    if (input.current && input.current.value !== query) input.current.value = query
  }, [query])

  useEffect(() => {
    if (!showPreview) return
    function onPointerDown(event: PointerEvent) {
      if (event.target instanceof Node && !form.current?.contains(event.target)) {
        setShowPreview(false)
        reset()
        updateQuery?.('')
      }
    }
    document.addEventListener('pointerdown', onPointerDown)
    return () => document.removeEventListener('pointerdown', onPointerDown)
  }, [showPreview, updateQuery, reset])

  const status = preview?.loading
    ? 'Searching…'
    : preview?.failed
      ? 'Search suggestions are unavailable.'
      : suggestions && !count
        ? 'No matching articles.'
        : ''
  const open = showPreview && !!(status || count)
  const expanded = open && count > 0
  const activeId = expanded ? options.activeId : undefined

  function close() {
    setShowPreview(false)
    reset()
    updateQuery?.('')
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    options.onKeyDown(
      event,
      showPreview,
      current.length >= BLOG_QUERY_MIN,
      () => {
        setShowPreview(true)
        updateQuery?.(draft)
      },
      close
    )
  }

  return (
    <BlogForm
      ref={form}
      className={`${styles.form} ${styles[variant]}`}
      role="search"
      action={BLOG_SEARCH}
      method="get"
      onSubmit={preview ? close : undefined}
      onBlur={
        preview
          ? (event) => {
              if (!event.currentTarget.contains(event.relatedTarget)) close()
            }
          : undefined
      }
    >
      <label className={styles.srOnly} htmlFor={`${id}q`}>
        Search articles
      </label>
      <span className={styles.field}>
        <GeneralSearch className={styles.icon} size={20} aria-hidden="true" />
        <input
          className={`${styles.input}${preview ? ` ${styles.enhanced}` : ''}`}
          ref={input}
          id={`${id}q`}
          type="search"
          name="q"
          defaultValue={query}
          placeholder="Search articles..."
          maxLength={BLOG_QUERY_MAX}
          autoComplete="off"
          role={preview ? 'combobox' : undefined}
          aria-autocomplete={preview ? 'list' : undefined}
          aria-expanded={preview ? expanded : undefined}
          aria-controls={expanded ? listId : undefined}
          aria-activedescendant={activeId}
          onKeyDown={preview ? onKeyDown : undefined}
          onChange={
            preview
              ? (event) => {
                  const value = event.currentTarget.value
                  setDraft(value)
                  reset()
                  setShowPreview(true)
                  updateQuery?.(value)
                }
              : undefined
          }
        />
        {preview && draft && (
          <button
            type="button"
            className={styles.clear}
            aria-label="Clear search"
            onClick={() => {
              if (input.current) {
                input.current.value = ''
                input.current.focus()
              }
              setDraft('')
              close()
            }}
          >
            ×
          </button>
        )}
      </span>
      {preview && (
        <div role="status" className={styles.srOnly}>
          {open ? status : ''}
        </div>
      )}
      {preview && (
        <div className={styles.preview} hidden={!open}>
          {status && (
            <div aria-hidden="true" className={styles.status}>
              {status}
            </div>
          )}
          <div id={listId} role="listbox" aria-label="Article suggestions" hidden={!count}>
            {open &&
              posts.map((post, index) => (
                <BlogLink
                  className={`${styles.option} ${styles.entry}`}
                  href={post.href}
                  key={post.slug}
                  role="option"
                  id={`${listId}-${index}`}
                  aria-selected={active === index}
                  tabIndex={-1}
                  onMouseDown={keepInputFocus}
                  onClick={close}
                >
                  <ResultsBlogEntry
                    product="web"
                    title={post.title}
                    summary={post.description}
                    term={current}
                    image={post.image?.url}
                    active={active === index}
                  />
                </BlogLink>
              ))}
            {open && more && (
              <BlogLink
                className={`${styles.option} ${styles.more}`}
                href={blogSearchHref(current)}
                role="option"
                id={`${listId}-${posts.length}`}
                aria-selected={active === posts.length}
                tabIndex={-1}
                onMouseDown={keepInputFocus}
                onClick={close}
              >
                See more results
              </BlogLink>
            )}
          </div>
        </div>
      )}
    </BlogForm>
  )
}
