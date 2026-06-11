import { useEffect, useState } from "react";
import { Button, Card, Descriptions, Space, Typography, message } from "antd";
import { invoke } from "@tauri-apps/api/core";

type AppStatus = { version: string; data_dir: string; schema_version: number };

export default function App() {
  const [status, setStatus] = useState<AppStatus | null>(null);
  const inTauri = "__TAURI_INTERNALS__" in window;

  useEffect(() => {
    if (!inTauri) return;
    invoke<AppStatus>("app_status")
      .then(setStatus)
      .catch((e) => message.error(String(e)));
  }, [inTauri]);

  return (
    <Space direction="vertical" size="large" style={{ padding: 24, width: "100%" }}>
      <Typography.Title level={3}>mem1 · 个人知识中枢（M0 骨架）</Typography.Title>
      <Card title="运行状态">
        {status ? (
          <Descriptions column={1}>
            <Descriptions.Item label="应用版本">{status.version}</Descriptions.Item>
            <Descriptions.Item label="数据目录">{status.data_dir}</Descriptions.Item>
            <Descriptions.Item label="Schema 版本">{status.schema_version}</Descriptions.Item>
          </Descriptions>
        ) : (
          <Typography.Text type="secondary">
            {inTauri ? "加载中…" : "（浏览器预览模式，无后端数据）"}
          </Typography.Text>
        )}
      </Card>
      <Button
        type="primary"
        disabled={!inTauri}
        onClick={() => invoke("open_data_dir").catch((e) => message.error(String(e)))}
      >
        打开数据目录
      </Button>
    </Space>
  );
}
