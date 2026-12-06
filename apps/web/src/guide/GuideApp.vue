<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useI18n } from "@rkdevtool/ui/i18n";
import ThemeSwitcher from "@rkdevtool/ui/theme-switcher";
import chinese from "../../../../docs/web-guide.zh-CN.md?raw";
import english from "../../../../docs/web-guide.en.md?raw";
import connection from "../../../../docs/images/web-guide/connection.png";
import advanced from "../../../../docs/images/web-guide/advanced.png";
import download from "../../../../docs/images/web-guide/download-image.png";
import upgrade from "../../../../docs/images/web-guide/upgrade-firmware.png";
import packageInfo from "../../package.json";
import { parseGuide } from "./content";

const { locale, setLocale, t } = useI18n();
const scroller = ref<HTMLElement | null>(null);
const header = ref<HTMLElement | null>(null);
const headerHeight = ref(80);
let headerObserver: ResizeObserver | null = null;
const activeSection = ref("section-1");
const images = {
  "images/web-guide/connection.png": { src: connection, width: 1280, height: 56 },
  "images/web-guide/advanced.png": { src: advanced, width: 1280, height: 800 },
  "images/web-guide/download-image.png": { src: download, width: 1280, height: 800 },
  "images/web-guide/upgrade-firmware.png": { src: upgrade, width: 1280, height: 800 },
};
const article = computed(() => parseGuide(locale.value === "zh-CN" ? chinese : english, images));
const sourceUrl = computed(
  () => `https://github.com/hiifong/rkdevtool/blob/main/docs/web-guide.${locale.value}.md`,
);

function updateActiveSection() {
  if (!scroller.value) return;
  const threshold = scroller.value.getBoundingClientRect().top + headerHeight.value + 24;
  let current = article.value.sections[0]?.id;
  for (const section of article.value.sections) {
    const heading = scroller.value.querySelector<HTMLElement>(`#${section.id}`);
    if (heading && heading.getBoundingClientRect().top <= threshold) current = section.id;
  }
  if (current) activeSection.value = current;
}

watch(
  article,
  async (value) => {
    document.title = `${value.title} · RKDevTool`;
    await nextTick();
    updateActiveSection();
  },
  { immediate: true },
);

onMounted(async () => {
  await nextTick();
  const measureHeader = () => {
    headerHeight.value = header.value?.getBoundingClientRect().height ?? 80;
  };
  measureHeader();
  headerObserver = new ResizeObserver(measureHeader);
  if (header.value) headerObserver.observe(header.value);
  await nextTick();
  if (/^#section-\d+$/.test(location.hash))
    scroller.value?.querySelector<HTMLElement>(location.hash)?.scrollIntoView();
  updateActiveSection();
});
onUnmounted(() => headerObserver?.disconnect());
</script>

<template>
  <div
    ref="scroller"
    class="guide-app"
    :style="{ '--guide-header-offset': `${headerHeight + 24}px` }"
    @scroll.passive="updateActiveSection"
  >
    <a class="guide-skip" href="#guide-content">{{ t("guide.skip") }}</a>
    <header ref="header" class="guide-header">
      <div class="guide-header__inner">
        <a class="guide-brand" href="../">
          <span class="guide-brand__mark" aria-hidden="true">RK</span>
          <span
            ><strong>RKDevTool</strong><small>{{ t("guide.label") }}</small></span
          >
        </a>
        <div class="guide-header__controls">
          <div class="guide-language" role="group" aria-label="Language / 语言">
            <button type="button" :aria-pressed="locale === 'zh-CN'" @click="setLocale('zh-CN')">
              中文
            </button>
            <button type="button" :aria-pressed="locale === 'en'" @click="setLocale('en')">
              EN
            </button>
          </div>
          <ThemeSwitcher />
          <a class="guide-back" href="../">
            <span>{{ t("guide.back") }}</span>
            <svg
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M5 12h14m-6-6 6 6-6 6" />
            </svg>
          </a>
        </div>
      </div>
    </header>

    <div class="guide-layout">
      <aside class="guide-toc">
        <details open>
          <summary>{{ t("guide.contents") }}</summary>
          <nav :aria-label="t('guide.contents')">
            <a
              v-for="(section, index) in article.sections"
              :key="section.id"
              :href="`#${section.id}`"
              :aria-current="activeSection === section.id ? 'location' : undefined"
            >
              <span class="guide-toc__number">{{ String(index + 1).padStart(2, "0") }}</span>{{
                section.title
              }}
            </a>
          </nav>
        </details>
        <a class="guide-toc__source" :href="sourceUrl" target="_blank" rel="noopener noreferrer"
          >{{ t("guide.source") }} ↗</a
        >
      </aside>

      <main id="guide-content" class="guide-content" tabindex="-1">
        <div class="guide-hero">
          <p class="guide-hero__eyebrow">
            WEBUSB · RUST / WASM <span>v{{ packageInfo.version }}</span>
          </p>
          <h1>{{ article.title }}</h1>
          <div class="guide-hero__intro guide-markdown" v-html="article.introduction" />
          <p class="guide-hero__image-hint">{{ t("guide.imageHint") }}</p>
          <div class="guide-hero__actions">
            <a href="#section-5">{{ t("guide.quickUpgrade") }} <span aria-hidden="true">↓</span></a>
            <a href="#section-4"
              >{{ t("guide.quickDownload") }} <span aria-hidden="true">↓</span></a
            >
          </div>
        </div>

        <section
          v-for="(section, index) in article.sections"
          :key="section.id"
          class="guide-section"
          :aria-labelledby="section.id"
        >
          <div class="guide-section__heading">
            <span aria-hidden="true">{{ String(index + 1).padStart(2, "0") }}</span>
            <h2 :id="section.id" tabindex="-1">{{ section.title }}</h2>
          </div>
          <div class="guide-markdown" v-html="section.html" />
        </section>

        <footer class="guide-footer">
          <span
            >RKDevTool <span class="guide-footer__version">v{{ packageInfo.version }}</span></span
          >
          <a
            href="https://github.com/hiifong/rkdevtool/issues"
            target="_blank"
            rel="noopener noreferrer"
            >{{ t("guide.feedback") }} ↗</a
          >
        </footer>
      </main>
    </div>
  </div>
</template>

<style scoped>
.guide-app {
  height: 100%;
  overflow-y: auto;
  scroll-padding-top: var(--guide-header-offset);
  background: var(--color-bg);
}
.guide-app a {
  color: inherit;
}
.guide-app :is(a, button, summary):focus-visible {
  outline: 2px solid var(--color-primary);
  outline-offset: 4px;
  border-radius: 4px;
}
.guide-skip {
  position: fixed;
  top: -100px;
  left: 20px;
  z-index: 30;
  padding: 12px 20px;
  background: var(--color-surface);
}
.guide-skip:focus {
  top: 12px;
}
.guide-header {
  position: sticky;
  top: 0;
  z-index: 20;
  border-bottom: 1px solid var(--color-border);
  background: var(--color-surface);
}
.guide-header__inner {
  max-width: 1280px;
  min-height: 80px;
  padding: 16px 40px;
  margin: auto;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 24px;
}
.guide-brand {
  display: inline-flex;
  align-items: center;
  gap: 12px;
  text-decoration: none;
  flex-shrink: 0;
}
.guide-brand__mark {
  display: grid;
  place-items: center;
  width: 40px;
  height: 40px;
  border: 1px solid var(--color-primary);
  border-radius: 12px;
  background: var(--color-primary-light);
  color: var(--color-primary);
  font-weight: 750;
  letter-spacing: -1px;
}
.guide-brand strong {
  display: block;
  font-size: 16px;
}
.guide-brand small {
  display: block;
  margin-top: 2px;
  color: var(--color-text-secondary);
  font-size: 11px;
}
.guide-header__controls {
  display: flex;
  align-items: center;
  gap: 24px;
}
.guide-language {
  display: flex;
  align-items: center;
  gap: 4px;
}
.guide-language button {
  border: 0;
  border-radius: 6px;
  padding: 6px 8px;
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 12px;
}
.guide-language button[aria-pressed="true"] {
  color: var(--color-primary);
  background: var(--color-primary-light);
}
.guide-back {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  border: 1px solid var(--color-border-strong);
  border-radius: 8px;
  padding: 8px 12px;
  text-decoration: none;
  white-space: nowrap;
  font-size: 12px;
}
.guide-back:hover {
  background: var(--color-surface-hover);
}
.guide-back svg {
  width: 16px;
  height: 16px;
}
.guide-layout {
  display: grid;
  grid-template-columns: 200px minmax(0, 1fr);
  gap: 64px;
  max-width: 1200px;
  padding: 56px 40px 40px;
  margin: auto;
}
.guide-toc {
  position: sticky;
  top: var(--guide-header-offset);
  align-self: start;
  max-height: calc(100dvh - var(--guide-header-offset) - 24px);
  overflow-y: auto;
}
.guide-toc summary {
  margin: 0 0 16px;
  list-style: none;
  font-size: 12px;
  font-weight: 700;
  letter-spacing: 0.06em;
  color: var(--color-text-secondary);
}
.guide-toc summary::-webkit-details-marker {
  display: none;
}
.guide-toc nav {
  display: grid;
  gap: 4px;
}
.guide-toc nav a {
  display: flex;
  align-items: baseline;
  gap: 12px;
  padding: 10px 12px;
  border-radius: 8px;
  text-decoration: none;
  font-size: 13px;
  color: var(--color-text-secondary);
  line-height: 1.5;
}
.guide-toc nav a:hover {
  background: var(--color-surface-hover);
}
.guide-toc nav a[aria-current] {
  background: var(--color-primary-light);
  color: var(--color-primary);
  font-weight: 600;
}
.guide-toc__number {
  font-family: var(--font-family-mono);
  font-size: 11px;
  opacity: 0.7;
}
.guide-toc__source {
  display: inline-block;
  margin: 28px 12px 0;
  text-decoration: none;
  font-size: 12px;
  color: var(--color-text-secondary) !important;
}
.guide-content {
  min-width: 0;
}
.guide-hero {
  margin-bottom: 56px;
}
.guide-hero__eyebrow {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 16px;
  margin: 0 0 20px;
  color: var(--color-primary);
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.08em;
}
.guide-hero__eyebrow span {
  padding: 4px 8px;
  border-radius: 6px;
  background: var(--color-surface);
  color: var(--color-text-secondary);
  letter-spacing: normal;
  font-family: var(--font-family-mono);
  font-weight: 400;
}
.guide-hero h1 {
  margin: 0 0 20px;
  font-size: clamp(28px, 4vw, 40px);
  line-height: 1.25;
  letter-spacing: -0.035em;
}
.guide-hero__intro {
  color: var(--color-text-secondary);
}
.guide-hero__intro :deep(p + p) {
  font-size: 12px;
  color: var(--color-text-secondary);
}
.guide-hero__image-hint {
  margin: 0;
  color: var(--color-text-secondary);
  font-size: 12px;
}
.guide-hero__actions {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  margin-top: 28px;
}
.guide-hero__actions a {
  display: inline-flex;
  align-items: center;
  gap: 20px;
  padding: 10px 16px;
  border: 1px solid var(--color-border-strong);
  border-radius: 8px;
  background: var(--color-surface);
  text-decoration: none;
  font-size: 13px;
  font-weight: 500;
}
.guide-hero__actions a:first-child {
  color: var(--color-primary);
  border-color: var(--color-primary);
}
.guide-hero__actions a:hover {
  background: var(--color-primary-light);
}
.guide-section {
  padding: 0 0 32px;
  margin-bottom: 32px;
  border-bottom: 1px solid var(--color-border);
}
.guide-section__heading {
  display: flex;
  align-items: center;
  gap: 14px;
  margin: 0 0 20px;
}
.guide-section__heading > span {
  display: grid;
  place-items: center;
  width: 30px;
  height: 30px;
  flex-shrink: 0;
  border: 1px solid var(--color-border);
  border-radius: 8px;
  color: var(--color-primary);
  background: var(--color-surface);
  font-family: var(--font-family-mono);
  font-size: 12px;
}
.guide-section h2 {
  margin: 0;
  font-size: 22px;
  line-height: 1.4;
  letter-spacing: -0.02em;
  scroll-margin-top: 4px;
}
.guide-markdown {
  font-size: 14px;
  line-height: 1.9;
  overflow-wrap: anywhere;
}
.guide-markdown :deep(p),
.guide-markdown :deep(ul),
.guide-markdown :deep(ol) {
  margin: 0 0 16px;
}
.guide-markdown :deep(ul),
.guide-markdown :deep(ol) {
  padding-left: 24px;
}
.guide-markdown :deep(li) {
  padding-left: 4px;
  margin: 8px 0;
}
.guide-markdown :deep(li::marker) {
  color: var(--color-text-secondary);
}
.guide-markdown :deep(strong) {
  font-weight: 650;
  color: var(--color-text-primary);
}
.guide-markdown :deep(a[href]) {
  color: var(--color-primary);
  text-underline-offset: 3px;
}
.guide-markdown :deep(code) {
  font-family: var(--font-family-mono);
  padding: 2px 5px;
  font-size: 0.9em;
  background: var(--color-surface-hover);
  border: 1px solid var(--color-border);
  border-radius: 4px;
}
.guide-markdown :deep(figure) {
  margin: 24px 0 8px;
}
.guide-markdown :deep(figure a) {
  display: block;
  border-radius: 12px;
}
.guide-markdown :deep(img) {
  display: block;
  width: 100%;
  height: auto;
  border: 1px solid var(--color-border-strong);
  border-radius: 12px;
  background: #f1f5f9;
}
.guide-markdown :deep(figcaption) {
  padding: 10px 4px;
  text-align: center;
  font-size: 12px;
  line-height: 1.6;
  color: var(--color-text-secondary);
}
.guide-footer {
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  gap: 16px;
  padding: 8px 0 16px;
  color: var(--color-text-secondary);
  font-size: 12px;
}
.guide-footer a {
  color: var(--color-primary);
  text-decoration: none;
}
.guide-footer__version {
  margin-left: 8px;
  color: var(--color-text-muted);
}
@media (max-width: 900px) {
  .guide-header__inner {
    padding: 16px 24px;
  }
  .guide-header__controls {
    gap: 12px;
  }
  .guide-layout {
    grid-template-columns: 176px minmax(0, 1fr);
    gap: 32px;
    padding: 40px 24px;
  }
}
@media (max-width: 700px) {
  .guide-header__inner {
    flex-wrap: wrap;
    gap: 14px;
  }
  .guide-header__controls {
    width: 100%;
    justify-content: space-between;
    gap: 8px;
  }
  .guide-layout {
    grid-template-columns: minmax(0, 1fr);
    gap: 32px;
    padding-top: 24px;
  }
  .guide-toc {
    position: static;
    max-height: none;
    padding: 16px;
    border: 1px solid var(--color-border);
    border-radius: 12px;
    background: var(--color-surface);
  }
  .guide-toc summary {
    cursor: pointer;
    margin-bottom: 0;
  }
  .guide-toc details[open] summary {
    margin-bottom: 12px;
  }
  .guide-toc nav {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .guide-toc nav a {
    padding: 8px;
    font-size: 12px;
    gap: 8px;
  }
  .guide-toc__source {
    margin-top: 16px;
  }
  .guide-hero {
    margin-bottom: 40px;
  }
}
@media (max-width: 400px) {
  .guide-header__inner {
    padding-inline: 16px;
  }
  .guide-header__controls {
    flex-wrap: wrap;
  }
  .guide-layout {
    padding-inline: 16px;
  }
  .guide-back {
    padding: 6px 8px;
  }
}
@media (prefers-reduced-motion: no-preference) {
  .guide-app {
    scroll-behavior: smooth;
  }
}
</style>
