import { useEffect, useState } from "react";
import { App as AntApp, Button, Card, Descriptions, Space, Typography } from "antd";
import { invoke, isTauri } from "@tauri-apps/api/core";

type AppStatus = { version: string; data_dir: string; schema_version: number };
const IN_TAURI = isTauri();

export default function SettingsPage() {
  const { message } = AntApp.useApp();
  const [status, setStatus] = useState<AppStatus | null>(null);
  useEffect(() => {
    if (!IN_TAURI) return;
    invoke<AppStatus>("app_status").then(setStatus).catch((e) => message.error(String(e)));
  }, [message]);
  return (
    <Space orientation="vertical" size="large" style={{ width: "100%" }}>
      <Typography.Title level={4}>设置</Typography.Title>
      <Card title="运行状态">
        {status ? (
          <Descriptions column={1}>
            <Descriptions.Item label="应用版本">{status.version}</Descriptions.Item>
            <Descriptions.Item label="数据目录">{status.data_dir}</Descriptions.Item>
            <Descriptions.Item label="Schema 版本">{status.schema_version}</Descriptions.Item>
          </Descriptions>
        ) : (
          <Typography.Text type="secondary">
            {IN_TAURI ? "加载中…" : "（浏览器预览模式）"}
          </Typography.Text>
        )}
      </Card>
      <Button
        type="primary"
        disabled={!IN_TAURI}
        onClick={() => invoke<void>("open_data_dir").catch((e) => message.error(String(e)))}
      >
        打开数据目录
      </Button>
      <Typography.Text type="secondary">
        Provider 配置、模型映射、MCP 接入等在 M2/M4 落地。
      </Typography.Text>
    </Space>
  );
}
