//! Eau de l'écran de bienvenue, rendue par Metal (`welcome_water.metal`) dans une fenêtre fille sans bord, placée
//! juste sous la fenêtre d'accueil (qui est transparente à cet endroit). Une image par image de GPUI : la cadence
//! suit l'écran (60 ou 120 Hz) et s'arrête dès que l'accueil ne la demande plus.
//!
//! Coût : un triangle plein écran et un shader de quelques dizaines d'opérations par pixel, rendu à la résolution
//! en points (la moitié des pixels Retina en largeur et en hauteur, agrandie par Core Animation : l'eau est
//! douce, la différence ne se voit pas). La fenêtre fille, la couche et les objets Metal sont libérés quand
//! l'accueil se ferme.

use std::ptr::NonNull;

use gpui_kit::Window;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSBackingStoreType, NSColor, NSView, NSWindow, NSWindowOrderingMode, NSWindowStyleMask};
use objc2_core_foundation::CGSize;
use objc2_foundation::NSString;
use objc2_metal::{
    MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary,
    MTLLoadAction, MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState, MTLStoreAction,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const SHADER: &str = include_str!("welcome_water.metal");

/// Même disposition que `Uniforms` dans le shader.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Uniforms {
    pub res: [f32; 2],
    pub time: f32,
    /// Secondes depuis le lancement de la goutte (négatif : pas de goutte).
    pub drop: f32,
    /// Souris, 0..1 depuis le haut gauche.
    pub mouse: [f32; 2],
    pub mouse_on: f32,
    /// 1 : image fixe (« Réduire les animations »).
    pub still: f32,
    /// Passages de la souris : x, y (0..1), âge (s), force (0 : vide).
    pub trail: [[f32; 4]; 8],
}

pub struct WaterSurface {
    parent: Retained<NSWindow>,
    child: Retained<NSWindow>,
    layer: Retained<CAMetalLayer>,
    queue: Retained<ProtocolObject<dyn objc2_metal::MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    visible: bool,
}

impl WaterSurface {
    /// La fenêtre AppKit d'une fenêtre GPUI (lecture seule : sans effet sur AppKit, sûre pendant le rendu).
    pub fn parent_of(window: &Window) -> Option<Retained<NSWindow>> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(h) = handle.as_raw() else { return None };
        // SAFETY : fenêtre GPUI vivante, fil principal.
        let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
        view.window()
    }

    /// Fenêtre fille sous `parent`, avec sa couche Metal et le shader compilé (~50 ms, une fois). À appeler hors
    /// du rendu GPUI : AppKit rappelle GPUI pendant ces opérations.
    pub fn attach(parent: Retained<NSWindow>) -> Result<Self, String> {
        let mtm = MainThreadMarker::new().ok_or("hors du fil principal")?;

        let device = MTLCreateSystemDefaultDevice().ok_or("pas de carte graphique Metal")?;
        let library = device.newLibraryWithSource_options_error(&NSString::from_str(SHADER), None).map_err(|e| format!("shader de l'eau : {}", e.localizedDescription()))?;
        let vertex = library.newFunctionWithName(&NSString::from_str("water_vertex")).ok_or("water_vertex introuvable")?;
        let fragment = library.newFunctionWithName(&NSString::from_str("water_fragment")).ok_or("water_fragment introuvable")?;
        let desc = MTLRenderPipelineDescriptor::new();
        desc.setVertexFunction(Some(&vertex));
        desc.setFragmentFunction(Some(&fragment));
        // SAFETY : l'attache 0 existe toujours.
        unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        let pipeline = device.newRenderPipelineStateWithDescriptor_error(&desc).map_err(|e| format!("pipeline de l'eau : {}", e.localizedDescription()))?;
        let queue = device.newCommandQueue().ok_or("file Metal indisponible")?;

        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setOpaque(true);
        layer.setMaximumDrawableCount(3);
        // résolution en points : Core Animation agrandit
        layer.setContentsScale(1.0);

        let frame = parent.frame();
        // SAFETY : fenêtre créée sur le fil principal ; libérée par nous seuls (setReleasedWhenClosed(false)).
        let child = unsafe {
            let w = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame, NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false);
            w.setReleasedWhenClosed(false);
            w
        };
        child.setOpaque(true);
        child.setBackgroundColor(Some(&NSColor::blackColor()));
        child.setIgnoresMouseEvents(true);
        child.setHasShadow(false);
        let content = child.contentView().ok_or("vue absente")?;
        content.setLayer(Some(&layer));
        content.setWantsLayer(true);
        // SAFETY : les deux fenêtres vivent sur le fil principal ; la fille est retirée dans `Drop`.
        unsafe { parent.addChildWindow_ordered(&child, NSWindowOrderingMode::Below) };
        Ok(Self { parent, child, layer, queue, pipeline, visible: true })
    }

    /// Affiche ou cache l'eau (cachée hors de la bienvenue, et pendant la sortie vers le HUD).
    pub fn set_visible(&mut self, on: bool) {
        if on == self.visible {
            return;
        }
        self.visible = on;
        if on {
            // SAFETY : fil principal.
            unsafe { self.parent.addChildWindow_ordered(&self.child, NSWindowOrderingMode::Below) };
        } else {
            self.parent.removeChildWindow(&self.child);
            self.child.orderOut(None);
        }
    }

    /// Une image. La taille suit la fenêtre d'accueil (plein écran posé après l'ouverture).
    pub fn draw(&self, mut u: Uniforms) {
        if !self.visible {
            return;
        }
        let frame = self.parent.frame();
        if self.child.frame() != frame {
            self.child.setFrame_display(frame, false);
        }
        let size = CGSize::new(frame.size.width.max(1.0), frame.size.height.max(1.0));
        if self.layer.drawableSize() != size {
            self.layer.setDrawableSize(size);
        }
        u.res = [size.width as f32, size.height as f32];
        let Some(drawable) = self.layer.nextDrawable() else { return };
        let Some(buffer) = self.queue.commandBuffer() else { return };
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY : l'attache 0 existe toujours.
        let att = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        att.setTexture(Some(&drawable.texture()));
        att.setLoadAction(MTLLoadAction::DontCare);
        att.setStoreAction(MTLStoreAction::Store);
        att.setClearColor(MTLClearColor { red: 0.0, green: 0.0, blue: 0.0, alpha: 1.0 });
        let Some(enc) = buffer.renderCommandEncoderWithDescriptor(&pass) else { return };
        enc.setRenderPipelineState(&self.pipeline);
        // SAFETY : Metal copie les octets ; `Uniforms` a la disposition du shader (repr(C)).
        unsafe {
            enc.setFragmentBytes_length_atIndex(NonNull::from(&u).cast(), std::mem::size_of::<Uniforms>(), 0);
            enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        enc.endEncoding();
        buffer.presentDrawable(ProtocolObject::from_ref(&*drawable));
        buffer.commit();
    }
}

impl Drop for WaterSurface {
    fn drop(&mut self) {
        self.parent.removeChildWindow(&self.child);
        self.child.orderOut(None);
        self.child.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le shader se compile et ses deux fonctions existent ; `Uniforms` a la taille attendue par Metal.
    #[test]
    fn shader_compiles() {
        assert_eq!(std::mem::size_of::<Uniforms>(), 160);
        let Some(device) = MTLCreateSystemDefaultDevice() else { return };
        let library = device.newLibraryWithSource_options_error(&NSString::from_str(SHADER), None).unwrap_or_else(|e| panic!("{}", e.localizedDescription()));
        for f in ["water_vertex", "water_fragment"] {
            assert!(library.newFunctionWithName(&NSString::from_str(f)).is_some(), "{f}");
        }
    }
}

#[cfg(test)]
mod render_check {
    use super::*;
    use objc2_metal::{MTLBuffer, MTLResourceOptions, MTLBlitCommandEncoder, MTLTextureDescriptor, MTLTextureUsage, MTLOrigin, MTLSize};

    /// Rend une image 64×64 hors écran et vérifie qu'elle n'est pas noire.
    #[test]
    fn shader_draws_something() {
        let Some(device) = MTLCreateSystemDefaultDevice() else { return };
        let library = device.newLibraryWithSource_options_error(&NSString::from_str(SHADER), None).unwrap();
        let desc = MTLRenderPipelineDescriptor::new();
        desc.setVertexFunction(Some(&library.newFunctionWithName(&NSString::from_str("water_vertex")).unwrap()));
        desc.setFragmentFunction(Some(&library.newFunctionWithName(&NSString::from_str("water_fragment")).unwrap()));
        unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        let pipeline = device.newRenderPipelineStateWithDescriptor_error(&desc).unwrap();
        let td = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::BGRA8Unorm, 64, 64, false) };
        td.setUsage(MTLTextureUsage::RenderTarget);
        let tex = device.newTextureWithDescriptor(&td).unwrap();
        let out = device.newBufferWithLength_options(64 * 64 * 4, MTLResourceOptions::StorageModeShared).unwrap();
        let queue = device.newCommandQueue().unwrap();
        let buffer = queue.commandBuffer().unwrap();
        let pass = MTLRenderPassDescriptor::new();
        let att = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        att.setTexture(Some(&tex));
        att.setLoadAction(MTLLoadAction::Clear);
        att.setStoreAction(MTLStoreAction::Store);
        let enc = buffer.renderCommandEncoderWithDescriptor(&pass).unwrap();
        enc.setRenderPipelineState(&pipeline);
        let u = Uniforms { res: [64.0, 64.0], time: 3.0, drop: 1.0, ..Default::default() };
        unsafe {
            enc.setFragmentBytes_length_atIndex(NonNull::from(&u).cast(), std::mem::size_of::<Uniforms>(), 0);
            enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        enc.endEncoding();
        let blit = buffer.blitCommandEncoder().unwrap();
        unsafe { blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(&tex, 0, 0, MTLOrigin { x: 0, y: 0, z: 0 }, MTLSize { width: 64, height: 64, depth: 1 }, &out, 0, 256, 64 * 256) };
        blit.endEncoding();
        buffer.commit();
        buffer.waitUntilCompleted();
        let px = unsafe { std::slice::from_raw_parts(out.contents().as_ptr() as *const u8, 64 * 64 * 4) };
        let centre = &px[(32 * 64 + 32) * 4..][..4];
        let sum: u64 = px.iter().map(|&b| b as u64).sum();
        eprintln!("centre BGRA {centre:?}, moyenne {}", sum / (64 * 64 * 4));
        assert!(sum / (64 * 64 * 3) > 5, "image noire");
    }
}
