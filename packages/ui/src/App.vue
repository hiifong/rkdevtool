<script setup lang="ts">
import AppShell from "./components/layout/AppShell.vue";

defineProps<{ guideHref?: string }>();
</script>

<template>
  <AppShell :guide-href="guideHref" />
</template>
