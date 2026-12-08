<script setup lang="ts">
import { computed, ref, useId, watch } from 'vue';
import AppSelect from './AppSelect.vue';

const model = defineModel<number>({ required: true });
const presets = [8000, 14000, 30000];
const custom = ref(!presets.includes(model.value));
const inputId = useId();
watch(model, (value) => {
  if (!presets.includes(value)) custom.value = true;
});
const selected = computed({
  get: () => (custom.value ? 'custom' : String(model.value)),
  set: (value: string) => {
    custom.value = value === 'custom';
    if (!custom.value) model.value = Number(value);
  },
});
function update(event: Event) {
  const input = event.target as HTMLInputElement;
  const value = Number(input.value);
  if (Number.isFinite(value) && input.value !== '')
    model.value = Math.round(Math.min(500, Math.max(1, value))) * 1000;
  input.value = String(model.value / 1000);
}
</script>

<template>
  <span class="bitrate-select">
    <AppSelect
      v-model="selected"
      aria-label="目标码率"
      :options="[
        ...presets.map((value) => ({ value: String(value), label: `${value / 1000} Mbps` })),
        { value: 'custom', label: '自定义' },
      ]"
    />
    <span v-if="custom" class="custom-bitrate">
      <input
        :id="inputId"
        type="number"
        min="1"
        max="500"
        step="1"
        :value="model / 1000"
        aria-label="自定义码率，1–500 Mbps 整数"
        @change="update"
        @blur="update"
        @keydown.enter="update"
      />
      <label :for="inputId">Mbps（1–500，整数）</label>
    </span>
  </span>
</template>

<style scoped>
.bitrate-select {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  align-items: center;
  min-width: 0;
}
.custom-bitrate {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  color: var(--muted);
  font-size: 12px;
}
.custom-bitrate input {
  width: 80px;
}
</style>
