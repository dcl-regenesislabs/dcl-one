import { TextArrow } from '../../../components/TextArrow/TextArrow'
import { BlogLink } from './BlogRouting'
import { BlogShell } from './BlogShell'
import { BLOG_HOME } from './blogModel'
import styles from './BlogNotFound.module.css'

export type BlogNotFoundKind = 'post' | 'category' | 'author'

export type BlogNotFoundProps = { kind: BlogNotFoundKind }

const TITLES: Record<BlogNotFoundKind, string> = {
  post: 'Post not found',
  category: 'Category not found',
  author: 'Author not found'
}

function BlogMessage({ title, text, back }: { title: string; text: string; back: boolean }) {
  return (
    <BlogShell>
      <div className={styles.box}>
        <h1 className={styles.title}>{title}</h1>
        <p className={styles.text}>{text}</p>
        {back ? (
          <TextArrow
            as={BlogLink}
            href={BLOG_HOME}
            label="Back to the Blog"
            arrow="start"
            viewport="responsive"
          />
        ) : null}
      </div>
    </BlogShell>
  )
}

/** The page for a post, category or author the blog does not have (the route answers 404). */
export function BlogNotFound({ kind }: BlogNotFoundProps) {
  return <BlogMessage title={TITLES[kind]} text="We couldn’t find that page on the blog." back />
}

/** The page shown while the blog's content source cannot be reached (the route answers 503). */
export function BlogUnavailable() {
  return (
    <BlogMessage
      title="The blog is temporarily unavailable"
      text="We couldn’t load the blog right now. Please try again in a few minutes."
      back={false}
    />
  )
}

export type BlogPreviewRefusal = 'invalid-link' | 'denied'

const REFUSALS: Record<BlogPreviewRefusal, { title: string; text: string }> = {
  'invalid-link': {
    title: 'Check your preview link',
    text: 'One or more parameters are missing or invalid. Check contentful_id, contentful_env, token.'
  },
  denied: {
    title: 'This preview link is not valid',
    text: 'Failed to load preview. Please check your preview URL and try again.'
  }
}

/** The page for a draft preview link that is malformed (the route answers 400) or whose token is refused (401). */
export function BlogPreviewRefused({ reason }: { reason: BlogPreviewRefusal }) {
  return <BlogMessage {...REFUSALS[reason]} back />
}
