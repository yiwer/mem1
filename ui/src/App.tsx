import { Layout, Menu } from "antd";
import {
  CommentOutlined, DatabaseOutlined, DeploymentUnitOutlined, FileSearchOutlined, SettingOutlined, ThunderboltOutlined, ToolOutlined,
} from "@ant-design/icons";
import { Navigate, Route, Routes, useLocation, useNavigate } from "react-router-dom";
import Library from "./pages/Library";
import DocDetailPage from "./pages/DocDetail";
import SearchPage from "./pages/Search";
import QaPage from "./pages/Qa";
import TasksPage from "./pages/Tasks";
import SettingsPage from "./pages/Settings";
import GraphPage from "./pages/Graph";
import DreamPage from "./pages/Dream";

export default function App() {
  const nav = useNavigate();
  const loc = useLocation();
  const seg = loc.pathname.split("/")[1] || "library";
  // 文档详情是资料库的下钻页——菜单高亮归位资料库
  const selected = seg === "doc" ? "/library" : "/" + seg;
  return (
    <Layout style={{ minHeight: "100vh" }}>
      <Layout.Sider theme="light" width={180}>
        <div style={{ padding: 16, fontWeight: 600 }}>mem1 知识中枢</div>
        <Menu
          mode="inline"
          selectedKeys={[selected]}
          onClick={(e) => nav(e.key)}
          items={[
            { key: "/library", icon: <DatabaseOutlined />, label: "资料库" },
            { key: "/search", icon: <FileSearchOutlined />, label: "搜索" },
            { key: "/qa", icon: <CommentOutlined />, label: "问答" },
            { key: "/graph", icon: <DeploymentUnitOutlined />, label: "图谱" },
            { key: "/dream", icon: <ThunderboltOutlined />, label: "整理" },
            { key: "/tasks", icon: <ToolOutlined />, label: "任务中心" },
            { key: "/settings", icon: <SettingOutlined />, label: "设置" },
          ]}
        />
      </Layout.Sider>
      <Layout.Content style={{ padding: 24, overflow: "auto" }}>
        <Routes>
          <Route path="/" element={<Navigate to="/library" replace />} />
          <Route path="/library" element={<Library />} />
          <Route path="/doc/:id" element={<DocDetailPage />} />
          <Route path="/search" element={<SearchPage />} />
          <Route path="/qa" element={<QaPage />} />
          <Route path="/graph" element={<GraphPage />} />
          <Route path="/dream" element={<DreamPage />} />
          <Route path="/tasks" element={<TasksPage />} />
          <Route path="/settings" element={<SettingsPage />} />
        </Routes>
      </Layout.Content>
    </Layout>
  );
}
