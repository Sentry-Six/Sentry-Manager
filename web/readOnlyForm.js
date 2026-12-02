// Keep saved values visible while leaving controls outside the form (such as the vehicle picker) usable.
export function makeFormReadOnly(form) {
  for (const control of form.elements) control.disabled = true;
  form.addEventListener('submit', (event) => event.preventDefault());
}
