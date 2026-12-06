// Import this module through the local Vite server and call
// runWebGuideBrowserChecks(). Uses real browser DOM, without configuring a runtime.
import { createApp, nextTick } from "vue";
import { createAppI18n } from "../packages/ui/src/i18n/index.ts";
import { createAppTheme } from "../packages/ui/src/composables/useTheme.ts";
import { renderMarkdown } from "../packages/ui/src/utils/markdown.ts";
import { parseGuide } from "../apps/web/src/guide/content.ts";
import GuideApp from "../apps/web/src/guide/GuideApp.vue";
import chinese from "../docs/web-guide.zh-CN.md?raw";
import english from "../docs/web-guide.en.md?raw";

function check(value, message) {
  if (!value) throw new Error(message);
}
function same(actual, expected, message) {
  check(JSON.stringify(actual) === JSON.stringify(expected), message);
}
function fragment(html) {
  const template = document.createElement("template");
  template.innerHTML = html;
  return template.content;
}
function checkSanitized(content, label) {
  check(
    !content.querySelector("script,style,svg,iframe,object,embed,link,meta,base,form,video,audio"),
    `${label}: untrusted HTML survived sanitization`,
  );
  check(
    [...content.querySelectorAll("*")].every((element) =>
      [...element.attributes].every(
        (attribute) => !/^on/i.test(attribute.name) && attribute.name !== "srcdoc",
      ),
    ),
    `${label}: an executable attribute survived sanitization`,
  );
}
function checkExternalLink(link, message) {
  check(
    link.target === "_blank" &&
      link.relList.contains("noopener") &&
      link.relList.contains("noreferrer"),
    message,
  );
}

export async function runWebGuideBrowserChecks() {
  const results = [];
  const paths = [
    "images/web-guide/connection.png",
    "images/web-guide/advanced.png",
    "images/web-guide/download-image.png",
    "images/web-guide/upgrade-firmware.png",
  ];
  const images = Object.fromEntries(
    paths.map((path) => [path, new URL(`/__guide-browser-checks/${path}`, location.href).href]),
  );
  const documents = [
    { locale: "zh-CN", markdown: chinese, title: "Web 版使用教程" },
    { locale: "en", markdown: english, title: "Web app user guide" },
  ];
  const sectionIds = Array.from({ length: 8 }, (_, index) => `section-${index + 1}`);

  for (const { locale, markdown, title } of documents) {
    const article = parseGuide(markdown, images);
    const sourceHeadings = [...markdown.matchAll(/^## (.+)$/gm)].map((match) => match[1]);
    check(article.title === title, `${locale}: the guide H1 was not extracted`);
    same(
      article.sections.map((section) => section.id),
      sectionIds,
      `${locale}: section anchors must remain section-1 through section-8`,
    );
    same(
      article.sections.map((section) => section.title),
      sourceHeadings,
      `${locale}: section titles differ from the source Markdown`,
    );
    const body = fragment(article.introduction + article.sections.map((s) => s.html).join(""));
    check(
      article.introduction.trim() && !body.querySelector("h1,h2"),
      `${locale}: article headings leaked into section content`,
    );
    const renderedImages = [...body.querySelectorAll("img")];
    same(
      renderedImages.map((image) => image.getAttribute("src")),
      Object.values(images),
      `${locale}: the four bundled screenshots were lost or reordered`,
    );
    check(body.querySelectorAll("figure").length === 4, `${locale}: screenshots lack figures`);
    for (const image of renderedImages) {
      check(
        image.alt &&
          image.closest("figure")?.querySelector("figcaption")?.textContent === image.alt,
        `${locale}: a screenshot caption differs from its alt text`,
      );
      const link = image.closest("a");
      check(link?.href === image.src, `${locale}: a screenshot opens a different image`);
      checkExternalLink(link, `${locale}: a screenshot link can retain its opener`);
    }
    check(
      !fragment(renderMarkdown(markdown)).querySelector("img"),
      `${locale}: screenshots appeared without an explicit image mapping`,
    );
    checkSanitized(body, `${locale} guide`);
  }
  results.push(
    "Both bundled guides retain their H1, eight stable sections and four local screenshots",
  );

  const originalTitle = document.title;
  for (const { locale, markdown } of documents) {
    const article = parseGuide(markdown, images);
    const host = document.createElement("div");
    const i18n = createAppI18n({ locale, storage: null, document: null });
    const app = createApp(GuideApp)
      .use(i18n)
      .use(createAppTheme({ storage: null, document: null, media: null }));
    document.body.append(host);
    try {
      app.mount(host);
      await nextTick();
      const headings = [...host.querySelectorAll(".guide-section h2")];
      const contents = [...host.querySelectorAll(".guide-toc nav a")];
      check(host.querySelector("h1")?.textContent === article.title, `${locale}: wrong article H1`);
      same(
        headings.map((heading) => heading.id),
        sectionIds,
        `${locale}: rendered section anchors differ from the parser`,
      );
      same(
        headings.map((heading) => heading.textContent),
        article.sections.map((section) => section.title),
        `${locale}: rendered headings differ from the parser`,
      );
      same(
        contents.map((link) => link.getAttribute("href")),
        sectionIds.map((id) => `#${id}`),
        `${locale}: the table of contents points to the wrong sections`,
      );
      same(
        contents.map((link) => {
          const label = link.cloneNode(true);
          label.querySelector(".guide-toc__number")?.remove();
          return label.textContent.trim();
        }),
        headings.map((heading) => heading.textContent),
        `${locale}: table of contents titles differ from their chapter headings`,
      );
    } finally {
      app.unmount();
      i18n.dispose();
      host.remove();
      document.title = originalTitle;
    }
  }
  results.push(
    "Chinese and English tables of contents match the rendered chapter titles and anchors",
  );

  const malicious = `# Safe guide

**Safe text**

~~~html
<img src=x onerror=alert(1)>
~~~

## Safe chapter

<script>globalThis.__guideInjected = true</script>
<img src=x onerror="globalThis.__guideInjected = true">
<svg onload="globalThis.__guideInjected = true"></svg>
<iframe srcdoc="<script>alert(1)</script>"></iframe>
<style>body { display: none }</style>

![remote](https://example.com/untrusted.png)
![unmapped](images/web-guide/not-bundled.png)
`;
  const sanitized = fragment(renderMarkdown(malicious, images));
  checkSanitized(sanitized, "Shared Markdown");
  check(!sanitized.querySelector("img"), "Remote or unmapped images survived the image policy");
  check(
    sanitized.querySelector("strong")?.textContent === "Safe text" &&
      sanitized.querySelector("code")?.textContent.includes("<img"),
    "Sanitization damaged formatting or stopped rendering code as literal text",
  );
  const parsed = parseGuide(malicious, images);
  check(parsed.title === "Safe guide", "Untrusted markup changed the article title");
  check(parsed.sections[0]?.title === "Safe chapter", "Untrusted markup changed a chapter title");
  const parsedBody = fragment(parsed.introduction + parsed.sections.map((s) => s.html).join(""));
  checkSanitized(parsedBody, "Parsed guide");
  check(!parsedBody.querySelector("img,figure"), "The parser recreated a filtered image");
  results.push(
    "Raw HTML, scripts, event handlers and remote or unmapped images stay out of guides",
  );

  const alt = 'Screenshot " onerror="alert(1) & details';
  const imageMarkdown = `![${alt}](${paths[0]})

![remote](https://example.com/image.png)

![unmapped](other.png)`;
  check(
    !fragment(renderMarkdown(imageMarkdown)).querySelector("img"),
    "The default Markdown renderer must not display any images",
  );
  const mapped = fragment(renderMarkdown(imageMarkdown, images));
  const mappedImages = [...mapped.querySelectorAll("img")];
  check(mappedImages.length === 1, "An image outside the explicit mapping was rendered");
  check(
    mappedImages[0].src === images[paths[0]] && mappedImages[0].alt === alt,
    "A mapped image destination or its literal alt text was damaged",
  );
  checkSanitized(mapped, "Mapped image alt text");
  const sizedImages = { [paths[0]]: { src: images[paths[0]], width: 1600, height: 900 } };
  const sizedMarkdown = fragment(renderMarkdown(imageMarkdown, sizedImages));
  const sizedGuide = fragment(parseGuide(imageMarkdown, sizedImages).introduction);
  for (const output of [sizedMarkdown, sizedGuide]) {
    const image = output.querySelector("img");
    check(
      image?.getAttribute("width") === "1600" && image.getAttribute("height") === "900",
      "Mapped screenshot dimensions were removed before rendering",
    );
    checkSanitized(output, "Mapped image dimensions");
  }
  results.push("Images require an explicit mapping and alt text remains a safe literal attribute");

  const links = [
    ...fragment(
      renderMarkdown(
        "[secure](https://example.com/guide?a=1&b=2) [plain](http://example.com/guide) \n\n[script](javascript:alert%281%29) [data](data:text/html,test) [relative](/settings) [protocol-relative](//example.com/guide)",
      ),
    ).querySelectorAll("a"),
  ];
  same(
    links.slice(0, 2).map((link) => link.href),
    ["https://example.com/guide?a=1&b=2", "http://example.com/guide"],
    "HTTP and HTTPS Markdown link destinations were damaged",
  );
  for (const link of links.slice(0, 2))
    checkExternalLink(link, "An external Markdown link can retain its opener");
  check(
    links.length === 6 && links.slice(2).every((link) => !link.hasAttribute("href")),
    "An unsafe, relative or protocol-relative link destination survived",
  );
  results.push("HTTP links use safe targets and rel values while unsafe destinations are removed");
  return results;
}
