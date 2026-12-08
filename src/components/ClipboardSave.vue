<script setup lang="ts">
import { onMounted } from 'vue';
import { useClipboard } from '../composables/useClipboard';
const props = defineProps<{ connectionId: string; sessionId: number }>();
const clipboard = useClipboard(props.sessionId, props.connectionId, true);
onMounted(() => {
  void clipboard.subscribe();
});
</script>

<template>
  <div v-if="clipboard.canSave.value && clipboard.fileOffer.value" class="clipboard-save">
    <span>{{ clipboard.fileOffer.value.name }} · {{ clipboard.fileOffer.value.fileCount }} 项</span>
    <button class="btn" :disabled="clipboard.saving.value" @click="clipboard.saveFiles">
      {{ clipboard.saving.value ? '保存中…' : '剪贴板文件另存为…' }}
    </button>
    <div v-for="transfer in clipboard.transfers.value" :key="transfer.transferId" role="status">
      {{ transfer.name }} ·
      {{ Math.round((transfer.completedBytes / Math.max(1, transfer.totalBytes)) * 100) }}%
      <button
        v-if="transfer.state === 'active'"
        class="btn"
        @click="clipboard.cancel(transfer.transferId)"
      >
        取消
      </button>
      <span v-else>{{ transfer.reason }}</span>
    </div>
    <p v-if="clipboard.saveError.value" role="alert">{{ clipboard.saveError.value }}</p>
  </div>
</template>

<style scoped>
.clipboard-save {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  padding: 12px 0;
}
.clipboard-save > div,
.clipboard-save > p {
  width: 100%;
  margin: 0;
}
</style>
