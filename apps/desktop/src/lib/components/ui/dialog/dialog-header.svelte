<script lang="ts">
	import { cn, type WithElementRef } from "$lib/utils.js";
	import { Button } from "$lib/components/ui/button";
	import XIcon from "@lucide/svelte/icons/x";
	import DialogTitle from "./dialog-title.svelte";
	import type { Snippet } from "svelte";
	import type { HTMLAttributes } from "svelte/elements";

	let {
		ref = $bindable(null),
		class: className,
		heading,
		onclose,
		closeDisabled = false,
		leading,
		actions,
		children,
		...restProps
	}: WithElementRef<Omit<HTMLAttributes<HTMLDivElement>, "onclose">> & {
		heading: string;
		onclose: () => void;
		closeDisabled?: boolean;
		leading?: Snippet;
		actions?: Snippet;
	} = $props();
</script>

<div
	bind:this={ref}
	data-slot="dialog-header"
	class={cn("flex flex-col gap-1", className)}
	{...restProps}
>
	<div class="flex min-h-[28px] items-center gap-2">
		{@render leading?.()}
		<DialogTitle class="min-w-0 flex-1 break-words">{heading}</DialogTitle>
		{@render actions?.()}
		<Button variant="ghost" size="icon-sm" class="size-[28px] text-muted-foreground"
			aria-label="Close" data-dialog-close onclick={onclose} disabled={closeDisabled}>
			<XIcon class="size-[14px]" aria-hidden="true" />
		</Button>
	</div>
	{@render children?.()}
</div>
