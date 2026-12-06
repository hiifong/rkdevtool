import DOMPurify from "dompurify";
import { Marked } from "marked";

export function externalMarkdownUrl(value: string): string | null {
  try {
    const url = new URL(value);
    return url.protocol === "https:" || url.protocol === "http:" ? url.href : null;
  } catch {
    return null;
  }
}

export interface MarkdownImage {
  src: string;
  width: number;
  height: number;
}
export type MarkdownImages = Readonly<Record<string, string | MarkdownImage>>;

/** Images are disabled unless their Markdown path is explicitly mapped to a bundled asset. */
export function renderMarkdown(content: string, images: MarkdownImages = {}): string {
  const markdown = new Marked({
    gfm: true,
    renderer: {
      html: () => "",
      image: ({ href, text }) => {
        const asset = images[href];
        const source = typeof asset === "string" ? asset : asset?.src;
        if (typeof source !== "string") return "";
        const image = document.createElement("img");
        image.setAttribute("src", source);
        image.alt = text;
        image.loading = "lazy";
        image.decoding = "async";
        if (typeof asset === "object") {
          image.width = asset.width;
          image.height = asset.height;
        }
        return image.outerHTML;
      },
    },
  });
  const html = markdown.parse(content, { async: false });
  const sanitized = DOMPurify.sanitize(html, {
    ALLOWED_TAGS: [
      "h1",
      "h2",
      "h3",
      "h4",
      "h5",
      "h6",
      "p",
      "br",
      "hr",
      "strong",
      "em",
      "del",
      "a",
      "ul",
      "ol",
      "li",
      "blockquote",
      "pre",
      "code",
      "table",
      "thead",
      "tbody",
      "tr",
      "th",
      "td",
      "input",
      "img",
    ],
    ALLOWED_ATTR: [
      "href",
      "title",
      "start",
      "type",
      "disabled",
      "checked",
      "src",
      "alt",
      "loading",
      "decoding",
      "width",
      "height",
    ],
    ALLOW_DATA_ATTR: false,
    ALLOW_ARIA_ATTR: false,
  });
  const template = document.createElement("template");
  template.innerHTML = sanitized;

  for (const link of template.content.querySelectorAll("a")) {
    const href = externalMarkdownUrl(link.getAttribute("href") ?? "");
    if (href) {
      link.href = href;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
    } else {
      link.removeAttribute("href");
    }
  }

  // GFM task lists are informational, not editable form controls.
  for (const input of template.content.querySelectorAll("input")) {
    input.type = "checkbox";
    input.disabled = true;
  }

  return template.innerHTML;
}
