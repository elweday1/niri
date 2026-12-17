use sauce_compositor_config::TabIndicatorPosition;
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use super::raw::ext_column_chrome::v1::server::{
    ext_column_chrome_manager_v1, ext_column_chrome_v1,
};
use crate::layout::ColumnChromeSlot;
use crate::protocols::EmptyData;

pub use ext_column_chrome_manager_v1::ExtColumnChromeManagerV1;
pub use ext_column_chrome_v1::ExtColumnChromeV1;

const VERSION: u32 = 1;

pub struct ColumnChromeManagerState;

pub struct ColumnChromeManagerGlobalData {
    filter: Box<dyn for<'c> Fn(&'c Client) -> bool + Send + Sync>,
}

pub trait ColumnChromeHandler {
    fn attach_column_chrome(
        &mut self,
        resource: ExtColumnChromeV1,
        surface: WlSurface,
        col_id: u64,
        slot: ColumnChromeSlot,
    );
    fn set_column_chrome_geometry(&mut self, resource: &ExtColumnChromeV1, slot: ColumnChromeSlot);
    fn destroy_column_chrome(&mut self, resource: &ExtColumnChromeV1);
}

impl ColumnChromeManagerState {
    pub fn new<D, F>(display: &DisplayHandle, filter: F) -> Self
    where
        D: GlobalDispatch<ExtColumnChromeManagerV1, ColumnChromeManagerGlobalData>,
        D: ColumnChromeHandler,
        D: 'static,
        F: for<'c> Fn(&'c Client) -> bool + Send + Sync + 'static,
    {
        let global_data = ColumnChromeManagerGlobalData {
            filter: Box::new(filter),
        };
        display.create_global::<D, ExtColumnChromeManagerV1, _>(VERSION, global_data);
        Self
    }
}

fn slot_from_wire(edge: u32, thickness: u32, gap: u32) -> ColumnChromeSlot {
    let edge = match edge {
        1 => TabIndicatorPosition::Bottom,
        2 => TabIndicatorPosition::Left,
        3 => TabIndicatorPosition::Right,
        _ => TabIndicatorPosition::Top,
    };
    ColumnChromeSlot {
        edge,
        thickness: f64::from(thickness.clamp(1, 512)),
        gap: f64::from(gap.min(256)),
    }
}

impl<D> GlobalDispatch2<ExtColumnChromeManagerV1, D> for ColumnChromeManagerGlobalData
where
    D: Dispatch<ExtColumnChromeManagerV1, EmptyData>,
    D: ColumnChromeHandler,
    D: 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        manager: New<ExtColumnChromeManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(manager, EmptyData);
    }

    fn can_view(&self, client: &Client) -> bool {
        (self.filter)(client)
    }
}

impl<D> Dispatch2<ExtColumnChromeManagerV1, D> for EmptyData
where
    D: Dispatch<ExtColumnChromeV1, EmptyData>,
    D: ColumnChromeHandler,
    D: 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _resource: &ExtColumnChromeManagerV1,
        request: <ExtColumnChromeManagerV1 as Resource>::Request,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_column_chrome_manager_v1::Request::Destroy => (),
            ext_column_chrome_manager_v1::Request::AttachSurface {
                id,
                surface,
                column_id_hi,
                column_id_lo,
                edge,
                thickness,
                gap,
            } => {
                let resource = data_init.init(id, EmptyData);
                let col_id = (u64::from(column_id_hi) << 32) | u64::from(column_id_lo);
                let slot = slot_from_wire(edge, thickness, gap);
                state.attach_column_chrome(resource, surface, col_id, slot);
            }
        }
    }
}

impl<D> Dispatch2<ExtColumnChromeV1, D> for EmptyData
where
    D: ColumnChromeHandler,
    D: 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        resource: &ExtColumnChromeV1,
        request: <ExtColumnChromeV1 as Resource>::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            ext_column_chrome_v1::Request::Destroy => {
                state.destroy_column_chrome(resource);
            }
            ext_column_chrome_v1::Request::SetGeometry {
                edge,
                thickness,
                gap,
            } => {
                let slot = slot_from_wire(edge.into(), thickness, gap);
                state.set_column_chrome_geometry(resource, slot);
            }
        }
    }

    fn destroyed(&self, state: &mut D, _client: ClientId, resource: &ExtColumnChromeV1) {
        state.destroy_column_chrome(resource);
    }
}
