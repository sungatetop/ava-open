import React, { useState } from 'react';
import { Upload, File, X, Check } from 'lucide-react';
import { open } from '@tauri-apps/plugin-dialog';
import { invoke } from '@tauri-apps/api/core';

export interface UploadedFile {
  name: string;
  path: string;          // 工作区绝对路径
  relativePath: string;  // 相对路径 (upload/xxx.png)
  mimeType?: string;
  preview?: string;      // base64 预览（图片）
}

interface FileUploadComponentProps {
  label: string;
  multiple?: boolean;
  accept?: string;
  workspacePath?: string;
  value: UploadedFile | UploadedFile[] | null;
  onChange: (files: UploadedFile | UploadedFile[] | null) => void;
}

export const FileUploadComponent: React.FC<FileUploadComponentProps> = ({
  label,
  multiple = true,
  accept,
  workspacePath,
  onChange,
}) => {
  const [uploading, setUploading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // 内部维护完整文件信息（含 preview 用于渲染）
  const [internalFiles, setInternalFiles] = useState<UploadedFile[]>([]);

  const handleSelectFiles = async () => {
    try {
      setError(null);
      const extensions = accept?.split(',').map(e => e.trim().replace('.', '')) || ['*'];

      const selected = await open({
        multiple,
        title: label,
        filters: extensions.includes('*')
          ? [{ name: '所有文件', extensions: ['*'] }]
          : [{ name: '文件', extensions }]
      });

      if (!selected) return;

      const paths = Array.isArray(selected) ? selected : [selected];
      setUploading(true);

      const uploadedFiles: UploadedFile[] = [];

      for (const srcPath of paths) {
        const destPath = await invoke<string>('copy_to_workspace', {
          srcPath,
          workspacePath: workspacePath || '',
          targetDir: 'upload'
        });

        const fileName = destPath.split(/[\\/]/).pop() || 'file';
        const relativePath = `upload/${fileName}`;

        const ext = fileName.split('.').pop()?.toLowerCase();
        const isImage = ['png', 'jpg', 'jpeg', 'gif', 'webp'].includes(ext || '');
        let preview: string | undefined;

        if (isImage) {
          try {
            const base64 = await invoke<string>('read_file_base64', { path: destPath });
            preview = `data:image/${ext === 'jpg' ? 'jpeg' : ext};base64,${base64}`;
          } catch (e) {
            console.error('Failed to read image as base64:', e);
          }
        }

        uploadedFiles.push({
          name: fileName,
          path: destPath,
          relativePath,
          mimeType: isImage ? `image/${ext === 'jpg' ? 'jpeg' : ext}` : undefined,
          preview,
        });
      }

      // 更新内部完整文件列表
      setInternalFiles(uploadedFiles);

      // 对外提交时过滤掉 preview（避免 base64 导致上下文超限）
      const submitData = multiple
        ? uploadedFiles.map(f => ({ name: f.name, path: f.path, relativePath: f.relativePath, mimeType: f.mimeType }))
        : { name: uploadedFiles[0]?.name, path: uploadedFiles[0]?.path, relativePath: uploadedFiles[0]?.relativePath, mimeType: uploadedFiles[0]?.mimeType };

      onChange(submitData);
    } catch (err) {
      const errorMsg = err instanceof Error ? err.message : String(err);
      setError(`上传失败: ${errorMsg}`);
    } finally {
      setUploading(false);
    }
  };

  const handleRemove = (index: number) => {
    const newFiles = [...internalFiles];
    newFiles.splice(index, 1);
    setInternalFiles(newFiles);

    // 对外提交时过滤掉 preview
    const submitData = multiple
      ? newFiles.map(f => ({ name: f.name, path: f.path, relativePath: f.relativePath, mimeType: f.mimeType }))
      : newFiles.length > 0 ? { name: newFiles[0]?.name, path: newFiles[0]?.path, relativePath: newFiles[0]?.relativePath, mimeType: newFiles[0]?.mimeType } : null;

    onChange(submitData);
  };

  // 使用内部文件列表进行渲染（含 preview）
  const displayFiles = internalFiles;

  return (
    <div className="space-y-3">
      <label className="text-[var(--text-xs)] font-semibold text-[var(--color-text-secondary)] tracking-wide">
        {label}
      </label>

      {/* 上传按钮 */}
      <button
        onClick={handleSelectFiles}
        disabled={uploading}
        className="w-full border-2 border-dashed border-[var(--color-border-default)] rounded-md px-6 py-8 hover:bg-[var(--color-accent-subtle)] transition-all disabled:opacity-50 disabled:cursor-not-allowed flex flex-col items-center gap-2"
      >
        {uploading ? (
          <>
            <div className="w-6 h-6 border-2 border-[var(--color-accent)] border-t-transparent rounded-full animate-spin" />
            <span className="text-[var(--text-sm)] text-[var(--color-text-secondary)]">上传中...</span>
          </>
        ) : (
          <>
            <Upload size={24} className="text-[var(--color-text-tertiary)]" />
            <span className="text-[var(--text-sm)] text-[var(--color-text-secondary)]">
              {multiple ? '点击选择多个文件' : '点击选择文件'}
            </span>
            {accept && (
              <span className="text-[var(--text-xs)] text-[var(--color-text-tertiary)]">
                支持格式：{accept}
              </span>
            )}
          </>
        )}
      </button>

      {/* 错误提示 */}
      {error && (
        <div className="p-3 bg-[var(--color-error-subtle)] border border-[var(--color-error-muted)] rounded-md">
          <p className="text-[var(--text-sm)] text-[var(--color-error)]">{error}</p>
        </div>
      )}

      {/* 上传成功提示 */}
      {displayFiles.length > 0 && !error && (
        <div className="p-2 bg-[var(--color-success-subtle)] border border-[var(--color-success-muted)] rounded-md">
          <p className="flex items-center gap-1 text-[var(--text-xs)] text-[var(--color-success)]">
            <Check size={12} /> 已上传 {displayFiles.length} 个文件
          </p>
        </div>
      )}

      {/* 已上传文件列表 */}
      {displayFiles.length > 0 && (
        <div className="space-y-2">
          {displayFiles.map((file, idx) => (
            <div
              key={idx}
              className="flex items-center gap-3 p-3 field"
            >
              {/* 文件图标 */}
              {file.preview ? (
                <img
                  src={file.preview}
                  alt={file.name}
                  className="w-10 h-10 rounded-sm object-cover"
                />
              ) : (
                <div className="w-10 h-10 rounded-sm bg-[var(--color-bg-panel)] border border-[var(--color-border-default)] flex items-center justify-center">
                  <File size={18} className="text-[var(--color-text-secondary)]" />
                </div>
              )}

              {/* 文件信息 */}
              <div className="flex-1 min-w-0">
                <p className="text-[var(--text-sm)] font-medium text-[var(--color-text-primary)] truncate">
                  {file.name}
                </p>
                <p className="text-[var(--text-xs)] text-[var(--color-text-tertiary)] font-mono">
                  {file.relativePath}
                </p>
              </div>

              {/* 删除按钮 */}
              <button
                onClick={() => handleRemove(idx)}
                aria-label={`移除附件 ${file.name}`}
                className="p-1.5 hover:bg-[var(--color-bg-hover)] rounded-sm transition-colors"
              >
                <X size={16} className="text-[var(--color-text-secondary)]" />
              </button>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};
