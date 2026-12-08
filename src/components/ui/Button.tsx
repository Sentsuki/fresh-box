import { type ButtonHTMLAttributes, forwardRef } from "react";
import { Spinner } from "./Spinner";
import { cn } from "./cn";

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "default" | "accent" | "subtle" | "ghost" | "danger";
  size?: "sm" | "md" | "lg";
  icon?: React.ReactNode;
  loading?: boolean;
}

// 填充色按钮（accent / danger）的停用态不能走通用的 `opacity-40`：整颗按钮
// 半透明后，字叠在被 Mica 冲淡的彩色底上对比度只剩 ~2.5:1，而且 Chromium
// 会对 opacity<1 的层关掉子像素抗锯齿，暗色模式下字就是糊的。改成 WinUI 的
// 做法 —— 停用的填充按钮退回中性的禁用底色 + 禁用文字色，不透明度保持 1。
// hover / active 也只在启用时生效，免得停用按钮一悬停又变回彩色。
const filledDisabled =
  "disabled:opacity-100 disabled:bg-(--wb-surface-hover) disabled:text-(--wb-text-disabled) disabled:border-(--wb-border-default)";

const variantClasses = {
  default:
    "bg-(--wb-surface-hover) hover:bg-(--wb-surface-active) border border-(--wb-border-default) text-(--wb-text-primary)",
  accent: cn(
    "bg-(--wb-accent) enabled:hover:bg-(--wb-accent-hover) enabled:active:bg-(--wb-accent-pressed) text-(--wb-accent-fg) border border-transparent font-medium",
    filledDisabled,
  ),
  subtle:
    "bg-(--wb-surface-hover) hover:bg-(--wb-surface-active) border border-transparent text-(--wb-text-primary)",
  ghost:
    "bg-transparent hover:bg-(--wb-surface-hover) border border-transparent text-(--wb-text-primary)",
  danger: cn(
    "bg-(--wb-error) enabled:hover:bg-(--wb-error-hover) enabled:active:bg-(--wb-error-hover) text-(--wb-error-fg) border border-transparent font-medium",
    filledDisabled,
  ),
};

const sizeClasses = {
  sm: "px-2 py-1 text-xs gap-1 rounded-(--wb-radius-sm)",
  md: "px-3 py-1.5 text-sm gap-1.5 rounded-(--wb-radius-md)",
  lg: "px-4 py-2 text-sm gap-2 rounded-(--wb-radius-md)",
};

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(
  (
    {
      variant = "default",
      size = "md",
      icon,
      loading = false,
      children,
      className = "",
      disabled,
      ...props
    },
    ref,
  ) => {
    return (
      <button
        ref={ref}
        disabled={disabled || loading}
        className={cn(
          "inline-flex items-center justify-center font-normal",
          "transition-colors duration-100",
          "focus-visible:outline focus-visible:outline-(--wb-accent) focus-visible:outline-offset-1",
          "disabled:opacity-40 disabled:cursor-not-allowed",
          variantClasses[variant],
          sizeClasses[size],
          className,
        )}
        {...props}
      >
        {loading ? (
          icon ? (
            // 有图标时，转圈占住和图标完全一样的格子（1em，字号 1.1em），
            // 加载前后按钮宽度不变，旁边的按钮不会被挤得跳一下。
            <span className="shrink-0 text-[1.1em] inline-flex">
              <Spinner className="w-[1em] h-[1em] border-t-current" />
            </span>
          ) : (
            <Spinner size="sm" className="mr-0.5 border-t-current" />
          )
        ) : (
          icon && <span className="shrink-0 text-[1.1em]">{icon}</span>
        )}
        {children}
      </button>
    );
  },
);

Button.displayName = "Button";
