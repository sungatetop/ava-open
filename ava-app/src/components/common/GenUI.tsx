import React, { useState } from 'react';
import {
  ChevronDown,
  Check,
  AlertCircle,
  Send,
  X
} from 'lucide-react';
import { FileUploadComponent } from './FileUploadComponent';

export interface UISchema {
  type: 'layout' | 'card' | 'form' | 'input' | 'select' | 'checkbox' | 'text' | 'file-upload' | 'number' | 'textarea' | 'email' | 'text-input' | 'static-text';
  key?: string;
  props?: Record<string, any>;
  children?: UISchema[];
}

interface GenUIProps {
  schema: UISchema;
  onSubmit: (data: any) => void;
  onCancel?: () => void;
  workspacePath?: string;
}

export const GenUI: React.FC<GenUIProps> = ({ schema, onSubmit, onCancel, workspacePath }) => {
  // 预处理：规范化 LLM 输出的任意 schema 结构
  // - 扁平结构：{type, title, fields[], ...} 与 嵌套 props/children 结构
  // - 大小写不敏感字段名（type/Type/TYPE）
  // - 缺少 type 时按内容推断：含 fields → form，含 options → select
  const normalizeSchema = (raw: any): any => {
    if (!raw || typeof raw !== 'object') return { type: 'text', content: String(raw ?? '') };
    if (Array.isArray(raw)) {
      return { type: 'layout', direction: 'col', children: raw.map((c, i) => normalizeSchema({ ...c, _i: i })) };
    }
    // 扁平化 key，允许大小写 / snake_case / camelCase
    const src: Record<string, any> = raw as Record<string, any>;
    const getKey = <T,>(names: string[]): T | undefined => {
      for (const name of names) {
        const k = Object.keys(src).find((k) => k.toLowerCase() === name.toLowerCase());
        if (k !== undefined && src[k] !== undefined && src[k] !== null) return src[k] as T;
      }
      return undefined;
    };
    const typeRaw =
      getKey<string>(['type', 'Type', 'kind', 'component']) ||
      (getKey<any[]>(['fields', 'children', 'items']) ? 'form' : undefined) ||
      (getKey<any[]>(['options', 'choices']) ? 'select' : undefined) ||
      (getKey<string>(['name']) ? 'input' : 'text');
    const type = typeof typeRaw === 'string' ? typeRaw.toLowerCase() : 'text';

    const childrenRaw = getKey<any[]>(['children', 'fields', 'items']) || [];
    const children = childrenRaw.map((c: any, i: number) => normalizeSchema({ ...c, _parentType: type, _i: i }));

    const propsOut: Record<string, any> = { ...src };
    // 常用字段统一到 camelCase/snake_case 双份，确保下游能取到
    const fieldMappings: [string, string[]][] = [
      ['label', ['label', 'Label', 'title']],
      ['name', ['name', 'Name', 'key', 'id']],
      ['placeholder', ['placeholder', 'hint', 'description']],
      ['options', ['options', 'choices', 'Options']],
      ['required', ['required', 'Required']],
      ['title', ['title', 'Title']],
      ['description', ['description', 'Description', 'subtitle']],
      ['submitLabel', ['submitLabel', 'submit_label', 'submitText']],
      ['rows', ['rows', 'minRows']],
      ['multiple', ['multiple']],
      ['accept', ['accept', 'mime']],
      ['default', ['default', 'defaultValue', 'value']],
      ['direction', ['direction', 'layout']],
      ['gap', ['gap', 'spacing']],
      ['variant', ['variant', 'size']],
      ['content', ['content', 'text', 'value']],
    ];
    for (const [target, sources] of fieldMappings) {
      const val = getKey(sources);
      if (val !== undefined) propsOut[target] = val;
    }
    // 如果是 layout/select 缺 direction/options，默认补上
    if ((type === 'layout' || type === 'col' || type === 'row') && !propsOut.direction) {
      propsOut.direction = type === 'row' ? 'row' : 'col';
    }

    return {
      type,
      key: propsOut.name ?? propsOut.key ?? propsOut.id ?? raw._i,
      props: propsOut,
      children,
    };
  };

  const normalizedSchema = normalizeSchema(schema);

  // 初始化默认值：从 fields 的 default / select 第一个 option 填入，避免受控组件 undefined → 非受控警告
  const buildInitialFormData = (node: any, acc: Record<string, any>): Record<string, any> => {
    const name = node.key || node.props?.name;
    if (name && !Array.isArray(name)) {
      if (node.props?.default !== undefined && node.props.default !== null) {
        acc[name as string] = node.props.default;
      } else if (node.type === 'select' && Array.isArray(node.props?.options) && node.props.options.length > 0) {
        // select 默认不选（保持占位），除非 required 且只有一个选项
        if (node.props.required && node.props.options.length === 1) {
          const onlyOpt = node.props.options[0];
          acc[name as string] = typeof onlyOpt === 'object' ? onlyOpt.value ?? onlyOpt.label : onlyOpt;
        }
      }
    }
    (node.children || []).forEach((c: any) => buildInitialFormData(c, acc));
    return acc;
  };
  const initialFormData = buildInitialFormData(normalizedSchema, {});
  const [formData, setFormData] = useState<Record<string, any>>(initialFormData);
  const [formErrors, setFormErrors] = useState<Record<string, string>>({});

  const handleInputChange = (key: string, value: any) => {
    setFormData(prev => ({ ...prev, [key]: value }));
    if (formErrors[key]) {
      setFormErrors((prev) => {
        const next = { ...prev };
        delete next[key];
        return next;
      });
    }
  };

  // 表单校验：required 字段非空
  const validateForm = (node: any = normalizedSchema): { ok: boolean; errors: Record<string, string> } => {
    const errors: Record<string, string> = {};
    const walk = (n: any) => {
      if (!n) return;
      const name = n.key || n.props?.name;
      const type = n.type;
      if (name && n.props?.required) {
        const val = formData[name as string];
        const isEmpty =
          val === undefined ||
          val === null ||
          val === '' ||
          (Array.isArray(val) && val.length === 0);
        if (isEmpty) {
          const label = n.props?.label || String(name);
          errors[name as string] = `请填写「${label}」`;
        }
      }
      if (type === 'email' && name && formData[name as string]) {
        const val = String(formData[name as string]);
        if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(val)) {
          errors[name as string] = '邮箱格式不正确';
        }
      }
      if (type === 'number' && name && formData[name as string] !== undefined && formData[name as string] !== '') {
        const n = Number(formData[name as string]);
        if (Number.isNaN(n)) errors[name as string] = '请输入有效的数字';
      }
      (n.children || []).forEach(walk);
    };
    walk(node);
    return { ok: Object.keys(errors).length === 0, errors };
  };

  const handleSubmitClick = () => {
    const { ok, errors } = validateForm();
    if (!ok) {
      setFormErrors(errors);
      return;
    }
    onSubmit(formData);
  };

  // 取消时提交"用户已取消"
  const handleCancel = () => {
    onSubmit({ cancelled: true, reason: "用户已取消", ...formData });
    onCancel?.();
  };

  // renderComponent：直接使用 normalizeSchema 产出的统一结构 { type, key, props, children }
  // 避免在这里再做一次 normalize 导致嵌套问题
  const renderComponent = (comp: any, index: number): React.ReactNode => {
    if (!comp) return null;

    // 兼容老调用方式：如果 comp 不是规范化结构（含非 props 嵌套 key），再做一次 normalize
    if (comp && typeof comp === 'object' && !('props' in comp) && !Array.isArray(comp)) {
      const reNorm = normalizeSchema(comp);
      return renderComponent(reNorm, index);
    }

    const type: string = String(comp.type || 'text').toLowerCase();
    const key: string | undefined = comp.key as string | undefined;
    const props: Record<string, any> = comp.props || {};
    const children: any[] = comp.children || [];

    // Determine if we should show a submit button
    const isFormType = type === 'form' || type === 'card';
    const hasSubmitLabel = props.submitLabel || props.submit_label || props.submitText;
    const submitLabel: string | null = hasSubmitLabel
      ? String(hasSubmitLabel)
      : isFormType
      ? '提交'
      : null;

    const errorText = key ? formErrors[key as string] : undefined;

    const wrapInMotion = (content: React.ReactNode) => (
      <div key={index}>{content}</div>
    );

    const renderFieldError = () =>
      errorText ? (
        <div className="flex items-start gap-1 mt-1 text-11 text-[var(--color-error)]">
          <AlertCircle size={12} className="shrink-0 mt-[2px]" />
          <span>{errorText}</span>
        </div>
      ) : null;

    // 静态文本样式映射（放在 switch 外，被多个 case 共享）
    const textVariants: Record<string, string> = {
      h1: 'text-[var(--text-3xl)] font-semibold text-[var(--color-text-primary)]',
      h2: 'text-[var(--text-2xl)] font-semibold text-[var(--color-text-primary)]',
      h3: 'text-[var(--text-xl)] font-semibold text-[var(--color-text-primary)]',
      h4: 'text-[var(--text-lg)] font-semibold text-[var(--color-text-primary)]',
      body: 'text-[var(--text-base)] text-[var(--color-text-secondary)] leading-relaxed',
      caption: 'text-[var(--text-xs)] text-[var(--color-text-tertiary)] tracking-wide',
    };

    switch (type) {
      case 'layout':
      case 'col':
      case 'row':
        const isRow = props.direction === 'row' || type === 'row';
        return wrapInMotion(
          <div
            className={`flex ${isRow ? 'flex-row flex-wrap' : 'flex-col'} gap-${props.gap || 4}`}
          >
            {children.map((child: any, i: number) => renderComponent(child, i))}
          </div>
        );

      case 'card':
        return wrapInMotion(
          <div className="bg-[var(--color-bg-panel)] rounded-lg border border-[var(--color-border-default)] overflow-hidden">
            <div className="p-5 space-y-4">
              {(props.title || props.description) && (
                <div className="space-y-1 mb-2">
                  {props.title && (
                    <h3 className="text-[var(--text-lg)] font-semibold text-[var(--color-text-primary)]">
                      {props.title}
                    </h3>
                  )}
                  {props.description && (
                    <p className="text-[var(--text-sm)] text-[var(--color-text-secondary)] leading-relaxed">
                      {props.description}
                    </p>
                  )}
                </div>
              )}
              {children.map((child: any, i: number) => renderComponent(child, i))}
            </div>
            {submitLabel && (
              <div className="px-5 py-3 bg-[var(--color-bg-sidebar)] border-t border-[var(--color-border-subtle)] flex justify-between">
                <button
                  onClick={handleCancel}
                  className="px-5 py-1.5 bg-[var(--color-bg-panel)] hover:bg-[var(--color-bg-hover)] text-[var(--color-text-secondary)] rounded-md font-medium transition-all flex items-center space-x-2 border border-[var(--color-border-default)] active:scale-95"
                >
                  <X size={16} />
                  <span>取消</span>
                </button>
                <button
                  onClick={handleSubmitClick}
                  className="px-6 py-1.5 bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] text-[var(--color-text-on-accent)] rounded-md font-medium transition-all flex items-center space-x-2 shadow-[var(--shadow-accent-sm)] active:scale-95"
                >
                  <Send size={16} />
                  <span>{submitLabel}</span>
                </button>
              </div>
            )}
          </div>
        );

      case 'form':
        return wrapInMotion(
          <div className="p-5 space-y-4 bg-[var(--color-bg-panel)] rounded-lg border border-[var(--color-border-default)]">
            {(props.title || props.description) && (
              <div className="space-y-1 mb-2">
                {props.title && (
                  <h3 className="text-[var(--text-lg)] font-semibold text-[var(--color-text-primary)]">
                    {props.title}
                  </h3>
                )}
                {props.description && (
                  <p className="text-[var(--text-sm)] text-[var(--color-text-secondary)] leading-relaxed">
                    {props.description}
                  </p>
                )}
              </div>
            )}
            {children.map((child: any, i: number) => renderComponent(child, i))}
            {submitLabel && (
              <div className="flex gap-3 mt-2">
                <button
                  onClick={handleCancel}
                  className="flex-1 py-2 bg-[var(--color-bg-panel)] hover:bg-[var(--color-bg-hover)] text-[var(--color-text-secondary)] rounded-md font-medium transition-all flex items-center justify-center space-x-2 border border-[var(--color-border-default)] active:scale-95"
                >
                  <X size={16} />
                  <span>取消</span>
                </button>
                <button
                  onClick={handleSubmitClick}
                  className="flex-1 py-2 bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] text-[var(--color-text-on-accent)] rounded-md font-medium transition-all flex items-center justify-center space-x-2 shadow-[var(--shadow-accent-sm)] active:scale-95"
                >
                  <Send size={16} />
                  <span>{submitLabel}</span>
                </button>
              </div>
            )}
          </div>
        );

      case 'input':
      case 'text-input':
      case 'email':
      case 'number':
      case 'password':
        return wrapInMotion(
          <div className="space-y-1">
            {props.label && (
              <label className="text-[var(--text-xs)] font-semibold text-[var(--color-text-secondary)] tracking-wide">
                {props.label}
                {props.required && <span className="text-[var(--color-error)] ml-1">*</span>}
              </label>
            )}
            <input
              type={
                type === 'email'
                  ? 'email'
                  : type === 'number'
                  ? 'number'
                  : type === 'password'
                  ? 'password'
                  : props.type || 'text'
              }
              placeholder={props.placeholder}
              required={props.required}
              className={`w-full bg-[var(--color-bg-input)] border rounded-md px-3 py-1.5 text-[var(--text-sm)] text-[var(--color-text-primary)] placeholder-[var(--color-text-tertiary)] focus:outline-none focus:border-[var(--color-border-focus)] transition-all ${
                errorText
                  ? 'border-[var(--color-error)] focus:ring-[var(--color-error)] focus:border-[var(--color-error)]'
                  : 'border-[var(--color-border-default)]'
              }`}
              onChange={(e) => key && handleInputChange(key, e.target.value)}
              value={key ? (formData[key] ?? '') : ''}
            />
            {renderFieldError()}
          </div>
        );

      case 'textarea':
        return wrapInMotion(
          <div className="space-y-1">
            {props.label && (
              <label className="text-[var(--text-xs)] font-semibold text-[var(--color-text-secondary)] tracking-wide">
                {props.label}
                {props.required && <span className="text-[var(--color-error)] ml-1">*</span>}
              </label>
            )}
            <textarea
              placeholder={props.placeholder}
              required={props.required}
              rows={props.rows || 4}
              className={`w-full bg-[var(--color-bg-input)] border rounded-md px-3 py-1.5 text-[var(--text-sm)] text-[var(--color-text-primary)] placeholder-[var(--color-text-tertiary)] focus:outline-none focus:border-[var(--color-border-focus)] transition-all resize-y min-h-[90px] ${
                errorText
                  ? 'border-[var(--color-error)] focus:ring-[var(--color-error)] focus:border-[var(--color-error)]'
                  : 'border-[var(--color-border-default)]'
              }`}
              onChange={(e) => key && handleInputChange(key, e.target.value)}
              value={key ? (formData[key] ?? '') : ''}
            />
            {renderFieldError()}
          </div>
        );

      case 'static-text':
      case 'display':
      case 'heading':
        const variant = type === 'heading' ? 'h3' : (props.variant || 'body');
        return wrapInMotion(
          <div className={textVariants[variant] || textVariants.body}>
            {props.content || props.text || props.label || ''}
          </div>
        );

      case 'text': // 歧义：如果有 name/key 就当 input，否则当静态文本
        if (key) {
          return wrapInMotion(
            <div className="space-y-1">
              {props.label && (
                <label className="text-[var(--text-xs)] font-semibold text-[var(--color-text-secondary)] tracking-wide">
                  {props.label}
                  {props.required && <span className="text-[var(--color-error)] ml-1">*</span>}
                </label>
              )}
              <input
                type={props.type || 'text'}
                placeholder={props.placeholder}
                required={props.required}
                className={`w-full bg-[var(--color-bg-input)] border rounded-md px-3 py-1.5 text-[var(--text-sm)] text-[var(--color-text-primary)] placeholder-[var(--color-text-tertiary)] focus:outline-none focus:border-[var(--color-border-focus)] transition-all ${
                  errorText
                    ? 'border-[var(--color-error)] focus:ring-[var(--color-error)] focus:border-[var(--color-error)]'
                    : 'border-[var(--color-border-default)]'
                }`}
                onChange={(e) => key && handleInputChange(key, e.target.value)}
                value={key ? (formData[key] ?? '') : ''}
              />
              {renderFieldError()}
            </div>
          );
        }
        return wrapInMotion(
          <div className={textVariants[props.variant || 'body'] || textVariants.body}>
            {props.content || props.text || props.label || ''}
          </div>
        );

      case 'select':
      case 'dropdown':
      case 'choice':
        const selectOpts = Array.isArray(props.options) ? props.options : [];
        return wrapInMotion(
          <div className="space-y-1">
            {props.label && (
              <label className="text-[var(--text-xs)] font-semibold text-[var(--color-text-secondary)] tracking-wide">
                {props.label}
                {props.required && <span className="text-[var(--color-error)] ml-1">*</span>}
              </label>
            )}
            <div className="relative">
              <select
                className={`w-full appearance-none bg-[var(--color-bg-input)] border rounded-md px-3 py-1.5 pr-8 text-[var(--text-sm)] text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)] transition-all cursor-pointer ${
                  errorText
                    ? 'border-[var(--color-error)] focus:ring-[var(--color-error)] focus:border-[var(--color-error)]'
                    : 'border-[var(--color-border-default)]'
                }`}
                onChange={(e) => key && handleInputChange(key, e.target.value)}
                value={key ? (formData[key] ?? '') : ''}
                required={props.required}
              >
                <option value="" disabled={props.required} className="text-[var(--color-text-tertiary)]">
                  {props.placeholder || '请选择...'}
                </option>
                {selectOpts.map((opt: any, i: number) => {
                  const value = typeof opt === 'object' ? (opt.value ?? opt.label) : opt;
                  const label = typeof opt === 'object' ? (opt.label ?? opt.value) : String(opt);
                  return (
                    <option key={i} value={value}>
                      {label}
                    </option>
                  );
                })}
              </select>
              <div className="absolute right-3 top-1/2 -translate-y-1/2 pointer-events-none text-[var(--color-text-tertiary)]">
                <ChevronDown size={14} />
              </div>
            </div>
            {renderFieldError()}
          </div>
        );

      case 'checkbox':
      case 'multi-select':
      case 'multiple-choice':
        const cbOpts = Array.isArray(props.options) ? props.options : [];
        const isMulti = cbOpts.length > 0;
        if (isMulti) {
          return wrapInMotion(
            <div className="space-y-2">
              {props.label && (
                <label className="text-[var(--text-xs)] font-semibold text-[var(--color-text-secondary)] tracking-wide">
                  {props.label}
                  {props.required && <span className="text-[var(--color-error)] ml-1">*</span>}
                </label>
              )}
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-y-2 gap-x-4">
                {cbOpts.map((opt: any, i: number) => {
                  const optValue = typeof opt === 'object' ? (opt.value ?? opt.label) : opt;
                  const optLabel = typeof opt === 'object' ? (opt.label ?? opt.value) : String(opt);
                  const currentValues = Array.isArray(formData[key as string])
                    ? formData[key as string]
                    : [];
                  const isChecked = currentValues.includes(optValue);

                  return (
                    <label
                      key={i}
                      className="flex items-center space-x-2 cursor-pointer group py-1"
                      onClick={(e) => {
                        e.preventDefault();
                        if (!key) return;
                        const nextValues = isChecked
                          ? currentValues.filter((v: any) => v !== optValue)
                          : [...currentValues, optValue];
                        handleInputChange(key, nextValues);
                      }}
                    >
                      <div
                        className={`w-4 h-4 rounded-xs border flex items-center justify-center transition-all flex-shrink-0 ${
                          isChecked
                            ? 'bg-[var(--color-accent)] border-[var(--color-accent)]'
                            : 'bg-[var(--color-bg-input)] border-[var(--color-border-default)] group-hover:bg-[var(--color-accent-subtle)]'
                        }`}
                      >
                        {isChecked && <Check size={12} className="text-[var(--color-text-on-accent)]" />}
                      </div>
                      <span className="text-[var(--text-sm)] text-[var(--color-text-secondary)] group-hover:text-[var(--color-text-primary)] transition-colors select-none">
                        {optLabel}
                      </span>
                    </label>
                  );
                })}
              </div>
              {renderFieldError()}
            </div>
          );
        }

        // 单 checkbox
        const singleChecked = key ? Boolean(formData[key as string]) : false;
        return wrapInMotion(
          <label
            className="flex items-center space-x-2 cursor-pointer group py-1"
            onClick={(e) => {
              e.preventDefault();
              if (!key) return;
              handleInputChange(key, !singleChecked);
            }}
          >
            <div
              className={`w-4 h-4 rounded-xs border flex items-center justify-center transition-all flex-shrink-0 ${
                singleChecked
                  ? 'bg-[var(--color-accent)] border-[var(--color-accent)] shadow-[var(--shadow-accent-sm)]'
                  : 'bg-[var(--color-bg-input)] border-[var(--color-border-default)] group-hover:bg-[var(--color-accent-subtle)]'
              }`}
            >
              {singleChecked && <Check size={12} className="text-[var(--color-text-on-accent)]" />}
            </div>
            <span className="text-[var(--text-sm)] text-[var(--color-text-secondary)] group-hover:text-[var(--color-text-primary)] transition-colors select-none">
              {props.label || ''}
            </span>
          </label>
        );

      case 'radio':
      case 'radio-group':
      case 'single-choice':
        const radioOpts = Array.isArray(props.options) ? props.options : [];
        const currentRadio = key ? formData[key as string] : undefined;
        return wrapInMotion(
          <div className="space-y-2">
            {props.label && (
              <label className="text-[var(--text-xs)] font-semibold text-[var(--color-text-secondary)] tracking-wide">
                {props.label}
                {props.required && <span className="text-[var(--color-error)] ml-1">*</span>}
              </label>
            )}
            <div className="space-y-1">
              {radioOpts.map((opt: any, i: number) => {
                const optValue = typeof opt === 'object' ? (opt.value ?? opt.label) : opt;
                const optLabel = typeof opt === 'object' ? (opt.label ?? opt.value) : String(opt);
                const checked = currentRadio === optValue;
                return (
                  <label
                    key={i}
                    className="flex items-center space-x-2 cursor-pointer group py-0.5"
                    onClick={(e) => {
                      e.preventDefault();
                      if (!key) return;
                      handleInputChange(key, optValue);
                    }}
                  >
                    <div
                      className={`w-4 h-4 rounded-full border flex items-center justify-center transition-all flex-shrink-0 ${
                        checked
                          ? 'bg-[var(--color-accent)] border-[var(--color-accent)]'
                          : 'bg-[var(--color-bg-input)] border-[var(--color-border-default)] group-hover:bg-[var(--color-accent-subtle)]'
                      }`}
                    >
                      {checked && <div className="w-2 h-2 rounded-full bg-white" />}
                    </div>
                    <span className="text-[var(--text-sm)] text-[var(--color-text-secondary)] group-hover:text-[var(--color-text-primary)] transition-colors select-none">
                      {optLabel}
                    </span>
                  </label>
                );
              })}
            </div>
            {renderFieldError()}
          </div>
        );

      case 'file':
      case 'file-upload':
        const fileMultiple =
          props.multiple === true || props.multiple === 'true' || props.multiple === undefined;
        return wrapInMotion(
          <div className="space-y-1">
            {props.label && (
              <label className="text-[var(--text-xs)] font-semibold text-[var(--color-text-secondary)] tracking-wide">
                {props.label}
                {props.required && <span className="text-[var(--color-error)] ml-1">*</span>}
              </label>
            )}
            <FileUploadComponent
              label={props.label || '文件上传'}
              multiple={fileMultiple}
              accept={props.accept}
              workspacePath={workspacePath}
              value={key ? formData[key] : null}
              onChange={(files) => {
                if (key) handleInputChange(key, files);
              }}
            />
            {renderFieldError()}
          </div>
        );

      default:
        // 兜底：按内容猜测最佳匹配类型
        if (Array.isArray(props.options) && props.options.length > 0) {
          return renderComponent({ type: 'select', key, props, children }, index);
        }
        if (key) {
          return renderComponent({ type: 'input', key, props, children }, index);
        }
        if (children && children.length > 0) {
          return renderComponent({ type: 'layout', key, props, children }, index);
        }
        // 完全未知 → 静态文本（不破坏布局）
        return wrapInMotion(
          <div className="text-[var(--text-sm)] text-[var(--color-text-secondary)] italic">
            [未知组件类型: {type}] {props.label || props.content || ''}
          </div>
        );
    }
  };

  return (
    <div className="space-y-6">
      {renderComponent(normalizedSchema, 0)}
    </div>
  );
};
