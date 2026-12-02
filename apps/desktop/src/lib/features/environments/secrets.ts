interface Declaration {
  name: string;
  secret?: boolean;
  disabled?: boolean;
}

export function environmentSecrets(declarations: Declaration[], supplied: Record<string, string> = {}) {
  const names = declarations.filter(row => row.secret && !row.disabled).map(row => row.name);
  const active = new Set(names);
  const values = Object.fromEntries(Object.entries(supplied).filter(([name]) => active.has(name)));
  return { names, values };
}
