import { renderMarkdown, type MarkdownImages } from "@rkdevtool/ui/markdown";

export interface GuideSection {
  id: string;
  title: string;
  html: string;
}

/** The article and its table of contents are derived from the same bundled Markdown. */
export function parseGuide(content: string, images: MarkdownImages) {
  const template = document.createElement("template");
  template.innerHTML = renderMarkdown(content, images);
  const title = template.content.querySelector("h1")?.textContent ?? "RKDevTool";
  template.content.querySelector("h1")?.remove();

  for (const image of template.content.querySelectorAll("img")) {
    const figure = document.createElement("figure");
    const link = document.createElement("a");
    link.href = image.getAttribute("src") ?? "";
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    const caption = document.createElement("figcaption");
    caption.textContent = image.alt;
    const parent = image.parentElement;
    if (parent?.tagName === "P" && parent.childNodes.length === 1) parent.replaceWith(figure);
    else image.replaceWith(figure);
    link.append(image);
    figure.append(link, caption);
  }

  const sections: GuideSection[] = [];
  let introduction = "";
  for (const node of template.content.childNodes) {
    if (node instanceof Element && node.tagName === "H2") {
      sections.push({
        id: `section-${sections.length + 1}`,
        title: node.textContent ?? "",
        html: "",
      });
      continue;
    }
    const wrapper = document.createElement("div");
    wrapper.append(node.cloneNode(true));
    const section = sections[sections.length - 1];
    if (section) section.html += wrapper.innerHTML;
    else introduction += wrapper.innerHTML;
  }
  return { title, introduction, sections };
}
