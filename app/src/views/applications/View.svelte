<script module lang="ts">
  export const meta = { title: 'Applications', order: 55, group: 'workspace', hint: 'What is installed, and what it holds' };
</script>
<script lang="ts">
  import InventoryView from '../../lib/ui/InventoryView.svelte';
</script>
<InventoryView kind="applications" />
