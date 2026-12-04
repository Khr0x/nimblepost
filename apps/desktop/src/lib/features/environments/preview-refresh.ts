export function schedulePreview<T>(resolve: () => Promise<T>, publish: (result: T) => void, delay = 140) {
  let current = true;
  const timer = setTimeout(async () => {
    const result = await resolve();
    if (current) publish(result);
  }, delay);
  return () => {
    current = false;
    clearTimeout(timer);
  };
}
