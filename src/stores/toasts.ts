/** Short messages shown in the corner of the window. */
import { create } from "zustand";

export type ToastTone = "info" | "success" | "error";

export interface ToastMessage {
  id: string;
  tone: ToastTone;
  title: string;
  description?: string;
}

interface ToastsStore {
  toasts: ToastMessage[];
  show: (toast: Omit<ToastMessage, "id" | "tone"> & { tone?: ToastTone }) => string;
  dismiss: (id: string) => void;
}

/** More than this many at once is noise: the oldest is dropped. */
const MAX_VISIBLE = 3;

export const useToastsStore = create<ToastsStore>()((set) => ({
  toasts: [],
  show: ({ tone = "info", ...rest }) => {
    const id = crypto.randomUUID();
    set((state) => ({ toasts: [...state.toasts, { id, tone, ...rest }].slice(-MAX_VISIBLE) }));
    return id;
  },
  dismiss: (id) => set((state) => ({ toasts: state.toasts.filter((toast) => toast.id !== id) })),
}));

/** Shows a toast from anywhere, including outside React. */
export function showToast(toast: Parameters<ToastsStore["show"]>[0]): string {
  return useToastsStore.getState().show(toast);
}
