// TODO(figma-ds): replace with the generated BlogArticle template when the DCL UI library lands
import { useId } from 'react'
import { Alert } from '../../../components/Alert/Alert'
import { TextArrow } from '../../../components/TextArrow/TextArrow'
import { ProfilePic } from '../../../components/ProfilePic/ProfilePic'
import { BlogBadge } from './BlogBadge'
import { BlogCover } from './BlogCover'
import { BlogPostCard } from './BlogPostCard'
import { BlogRichText } from './BlogRichText'
import { BlogLink } from './BlogRouting'
import { BlogShare } from './BlogShare'
import { BlogShell } from './BlogShell'
import { BlogTabsMenu } from './BlogTabsMenu'
import {
  BLOG_HOME,
  blogAuthorHref,
  formatBlogDate,
  type BlogArticle,
  type BlogCategory,
  type BlogRelatedCard
} from './blogModel'
import styles from './BlogArticlePage.module.css'

type PublishedArticle = {
  preview?: false
  /** The post's absolute public URL, for sharing. */
  shareUrl: string
  /** Null when they could not be read: like an empty list, no related section. */
  related: readonly BlogRelatedCard[] | null
}

/** A CMS draft: a banner says so, and it has no share links or related posts, as it has no public URL yet. */
type PreviewArticle = { preview: true }

export type BlogArticlePageProps = {
  post: BlogArticle
  categories: readonly BlogCategory[]
} & (PublishedArticle | PreviewArticle)

/** One post: header, byline and share, the hero, the standfirst, the body, then related posts. */
export function BlogArticlePage(props: BlogArticlePageProps) {
  const { post, categories } = props
  const related = props.preview ? null : props.related
  const relatedId = useId()
  const date = formatBlogDate(post.publishedAt)
  const sameCategory = related?.every((r) => r.category.slug === post.category.slug)
  return (
    <BlogShell>
      <BlogTabsMenu
        categories={categories}
        activeCategory={post.category.slug}
        current="true"
        query=""
      />
      <article className={styles.article}>
        {props.preview ? (
          <Alert className={styles.previewBanner} tone="warning" title="Preview Mode">
            You are viewing an unpublished post from Contentful
          </Alert>
        ) : null}
        <TextArrow
          as={BlogLink}
          className={styles.back}
          href={BLOG_HOME}
          label="Back to blog"
          arrow="start"
          viewport="responsive"
        />
        <p className={styles.meta}>
          <BlogBadge category={post.category} />
          <span>
            {date ? (
              <>
                <time dateTime={post.publishedAt}>{date}</time> ·{' '}
              </>
            ) : null}
            {post.readMinutes} min read
          </span>
        </p>
        <h1 className={styles.title}>{post.title}</h1>
        <div className={styles.byline}>
          {post.author.name ? (
            <p className={styles.author}>
              <ProfilePic
                name={post.author.name}
                src={post.author.image}
                alt=""
                size={56}
                ring={false}
                fallback="gradient"
                loading="lazy"
              />
              {post.author.slug ? (
                <BlogLink className={styles.authorName} href={blogAuthorHref(post.author.slug)}>
                  {post.author.name}
                </BlogLink>
              ) : (
                <span className={styles.authorName}>{post.author.name}</span>
              )}
            </p>
          ) : null}
          {props.preview ? null : (
            <div className={styles.share}>
              <BlogShare title={post.title} url={props.shareUrl} />
            </div>
          )}
        </div>
        <BlogCover className={styles.hero} image={post.image} hue={post.hue} priority />
        <p className={styles.lead}>{post.description}</p>
        <BlogRichText body={post.body} assets={post.assets} />
      </article>
      {related?.length ? (
        <section className={styles.related} aria-labelledby={relatedId}>
          <h2 className={styles.relatedTitle} id={relatedId}>
            {sameCategory ? `More on ${post.category.title}` : 'More from the blog'}
          </h2>
          <ul className={styles.relatedList}>
            {related.map((card) => (
              <li key={card.slug}>
                <BlogPostCard variant="related" post={card} />
              </li>
            ))}
          </ul>
        </section>
      ) : null}
    </BlogShell>
  )
}
