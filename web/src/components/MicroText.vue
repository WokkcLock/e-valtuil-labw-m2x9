<script lang="ts">
import { defineComponent, h, type PropType } from 'vue'
import { renderMicroMarkup } from '../utils/microMarkup'

// 把服务端清洗过的微标记 HTML 渲染成真正的 VNode（不经过 v-html）；tag 决定外层元素
export default defineComponent({
  props: { tag: { type: String, required: true }, html: { type: String as PropType<string | null>, default: null } },
  setup(props) { return () => h(props.tag, props.html ? renderMicroMarkup(props.html) : []) },
})
</script>