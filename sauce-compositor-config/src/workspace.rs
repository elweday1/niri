use crate::LayoutPart;

#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    
    pub name: WorkspaceName,
    
    pub open_on_output: Vec<String>,
    
    pub layout: Option<WorkspaceLayoutPart>,
    
    pub hidden: bool,
    
    pub layout_mode: sauce_compositor_ipc::WorkspaceLayoutMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceName(pub String);

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceLayoutPart(pub LayoutPart);




