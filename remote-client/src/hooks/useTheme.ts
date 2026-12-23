import { useCallback, useState } from "react";

export type Theme = "light" | "dark";

const STORAGE_KEY = "orbita-theme";

// O tema inicial já foi aplicado no <html> pelo script do index.html
// (escolha salva ou preferência do sistema, sem flash). Aqui só lemos
// esse valor e alternamos persistindo a escolha do usuário.
function currentTheme(): Theme {
  return document.documentElement.dataset.theme === "dark" ? "dark" : "light";
}

export function useTheme(): { theme: Theme; toggleTheme: () => void } {
  const [theme, setTheme] = useState<Theme>(currentTheme);

  const toggleTheme = useCallback(() => {
    const next: Theme = currentTheme() === "dark" ? "light" : "dark";
    document.documentElement.dataset.theme = next;
    try {
      localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // Sem armazenamento, o tema vale só para esta visita.
    }
    const meta = document.querySelector('meta[name="theme-color"]');
    meta?.setAttribute("content", next === "dark" ? "#12141A" : "#F4F4F2");
    setTheme(next);
  }, []);

  return { theme, toggleTheme };
}
