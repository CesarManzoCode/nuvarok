//! Clase HID: los teclados y ratones de arranque (subclase 1, protocolo 1 o 2),
//! también los combinados. Las demás interfaces HID (paneles, táctiles, mandos,
//! tabletas, controles de consumo sueltos, las de fabricante) no se toman: se
//! publican en el administrador para los módulos de la familia `entrada`.
//!
//! Por cada interfaz de arranque con un endpoint de interrupción de entrada:
//! 1. Lee su descriptor de reporte y lo interpreta (`hid_reporte`); sirve
//!    cualquier forma de reporte, con o sin identificadores.
//! 2. Si no se puede leer o no trae ni teclas ni ratón y la interfaz es de
//!    arranque (subclase 1), la pasa al protocolo de arranque
//!    (`SET_PROTOCOL(0)`) y usa el descriptor estándar del teclado o del ratón.
//! 3. Pide reposo infinito (`SET_IDLE(0)`) y deja armada la transferencia de
//!    interrupción.
//!
//! Cada reporte se compara con el anterior del mismo identificador y se
//! publican las teclas que se presionan y se sueltan (con la repetición
//! automática de la última presionada: 500 ms de espera y 30 por segundo) y
//! el movimiento y los botones del ratón.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use usb::{EventoUsb, estado_tecla, tipo_evento};

use super::hid_reporte::{self, Descriptor, Lectura, RATON_ARRANQUE, TECLADO_ARRANQUE};
use super::{Clase, Completada, ContextoClase, InfoDispositivo, Manejador, Reclamo};
use crate::descriptores::{ConfiguracionUsb, SolicitudControl, solicitud, tipo, tipo_solicitud};
use crate::error::{Causa, ErrorUsb, R};

/// Clase HID.
const CLASE_HID: u8 = 3;
/// Subclase de arranque.
const SUBCLASE_ARRANQUE: u8 = 1;
const PROTOCOLO_TECLADO: u8 = 1;
const PROTOCOLO_RATON: u8 = 2;
/// `wValue` de `SET_REPORT` para un informe de salida (HID 1.11, 7.2.2).
const INFORME_SALIDA: u16 = 0x0200;
/// Espera antes de empezar a repetir una tecla.
const ESPERA_REPETICION: Duracion = Duracion::desde_ms(500);
/// Intervalo entre repeticiones.
const INTERVALO_REPETICION: Duracion = Duracion::desde_ms(33);
/// Errores seguidos tras los que se deja de contar en el registro.
const MAX_ERRORES_ANOTADOS: u32 = 5;

pub struct ClaseHid;

impl Clase for ClaseHid {
    fn nombre(&self) -> &'static str {
        "hid"
    }

    fn reconocer(&self, _aparato: &InfoDispositivo, configuracion: &ConfiguracionUsb) -> Vec<Reclamo> {
        configuracion
            .principales()
            .filter(|i| {
                i.clase == CLASE_HID
                    && i.subclase == SUBCLASE_ARRANQUE
                    && matches!(i.protocolo, PROTOCOLO_TECLADO | PROTOCOLO_RATON)
                    && i.interrupcion_entrada().is_some()
            })
            .map(|i| Reclamo::de_una(i.numero))
            .collect()
    }

    fn crear(&self, _aparato: &InfoDispositivo, configuracion: &ConfiguracionUsb, reclamo: &Reclamo) -> R<Box<dyn Manejador>> {
        let (numero, alterna) = *reclamo.interfaces.first().ok_or_else(|| ErrorUsb::descriptor("reclamo HID sin interfaz"))?;
        let interfaz = configuracion
            .interfaz(numero, alterna)
            .ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz {} no está en la configuración", numero)))?;
        let endpoint = interfaz
            .interrupcion_entrada()
            .ok_or_else(|| ErrorUsb::descriptor(format!("la interfaz HID {} no tiene endpoint de interrupción de entrada", numero)))?;
        // Descriptor HID: bLength, 0x21, bcdHID(2), país, cantidad, (tipo, largo(2))…
        let mut largo_reporte = 0u16;
        if let Some(h) = interfaz.extra(tipo::HID) {
            let cantidad = usize::from(*h.get(5).unwrap_or(&0));
            for k in 0..cantidad {
                let base = 6 + 3 * k;
                if h.get(base) == Some(&tipo::REPORTE_HID) && base + 2 < h.len() {
                    largo_reporte = u16::from_le_bytes([h[base + 1], h[base + 2]]);
                }
            }
        }
        Ok(Box::new(Hid {
            interfaz: numero,
            subclase: interfaz.subclase,
            protocolo: interfaz.protocolo,
            endpoint: endpoint.direccion,
            largo_endpoint: usize::from(endpoint.tamano_paquete()),
            largo_reporte,
            descriptor: None,
            anteriores: Vec::new(),
            botones: 0,
            repeticion: None,
            usa: String::new(),
            errores: 0,
            arranque: false,
        }))
    }
}

struct Repeticion {
    pagina: u16,
    codigo: u16,
    proximo: Instante,
}

pub struct Hid {
    interfaz: u8,
    subclase: u8,
    protocolo: u8,
    endpoint: u8,
    largo_endpoint: usize,
    largo_reporte: u16,
    descriptor: Option<Descriptor>,
    /// Teclas activas del último reporte de cada identificador.
    anteriores: Vec<(u8, Vec<(u16, u16)>)>,
    botones: u32,
    repeticion: Option<Repeticion>,
    usa: String,
    errores: u32,
    /// Quedó en el protocolo de arranque.
    arranque: bool,
}

impl Hid {
    fn evento(ctx: &mut dyn ContextoClase, tipo: u32) -> EventoUsb {
        EventoUsb {
            tipo,
            dispositivo: ctx.aparato().id,
            instante_ns: Instante::ahora().como_ns().max(0) as u64,
            ..EventoUsb::default()
        }
    }

    fn tecla(ctx: &mut dyn ContextoClase, pagina: u16, codigo: u16, estado: u8, modificadores: u8) {
        let mut e = Hid::evento(ctx, tipo_evento::TECLA);
        e.pagina = pagina;
        e.codigo = codigo;
        e.estado = estado;
        e.modificadores = modificadores;
        ctx.publicar(e);
    }

    fn procesar(&mut self, ctx: &mut dyn ContextoClase, reporte: &[u8]) {
        let Some(descriptor) = &self.descriptor else { return };
        let Some(l) = descriptor.decodificar(reporte) else { return };
        if l.tiene_teclas {
            self.teclas(ctx, &l);
        }
        if l.tiene_raton {
            self.raton(ctx, &l);
        }
    }

    fn teclas(&mut self, ctx: &mut dyn ContextoClase, l: &Lectura) {
        let posicion = match self.anteriores.iter().position(|(id, _)| *id == l.id) {
            Some(p) => p,
            None => {
                self.anteriores.push((l.id, Vec::new()));
                self.anteriores.len() - 1
            }
        };
        let anterior = core::mem::take(&mut self.anteriores[posicion].1);
        for &(pagina, codigo) in anterior.iter().filter(|t| !l.teclas.contains(t)) {
            Hid::tecla(ctx, pagina, codigo, estado_tecla::SOLTADA, l.modificadores);
            if self.repeticion.as_ref().is_some_and(|r| r.pagina == pagina && r.codigo == codigo) {
                self.repeticion = None;
            }
        }
        let ahora = Instante::ahora();
        for &(pagina, codigo) in l.teclas.iter().filter(|t| !anterior.contains(t)) {
            Hid::tecla(ctx, pagina, codigo, estado_tecla::PRESIONADA, l.modificadores);
            // Solo repiten las teclas de verdad (letras, números, flechas…), no los modificadores.
            if pagina == usb::pagina::TECLADO && (4..0xe0).contains(&codigo) {
                self.repeticion = Some(Repeticion { pagina, codigo, proximo: ahora.mas(ESPERA_REPETICION) });
            }
        }
        self.anteriores[posicion].1 = l.teclas.clone();
    }

    fn raton(&mut self, ctx: &mut dyn ContextoClase, l: &Lectura) {
        let cambiados = self.botones ^ l.botones;
        if l.x == 0 && l.y == 0 && l.rueda == 0 && l.rueda_h == 0 && cambiados == 0 {
            return;
        }
        self.botones = l.botones;
        let mut e = Hid::evento(ctx, tipo_evento::RATON);
        e.dx = l.x;
        e.dy = l.y;
        e.rueda = l.rueda;
        e.rueda_h = l.rueda_h;
        e.botones = l.botones;
        e.cambiados = cambiados;
        ctx.publicar(e);
    }
}

impl Manejador for Hid {
    fn nombre(&self) -> String {
        if self.usa.is_empty() { String::from("hid") } else { format!("hid-{}", self.usa) }
    }

    fn iniciar(&mut self, ctx: &mut dyn ContextoClase) -> R<()> {
        let interfaz = u16::from(self.interfaz);
        let mut descriptor: Option<Descriptor> = None;
        if self.largo_reporte > 0 {
            let pedido = SolicitudControl::nueva(
                tipo_solicitud::ENTRADA | tipo_solicitud::ESTANDAR | tipo_solicitud::INTERFAZ,
                solicitud::OBTENER_DESCRIPTOR,
                u16::from(tipo::REPORTE_HID) << 8,
                interfaz,
            );
            match ctx.control(pedido, &[], usize::from(self.largo_reporte)) {
                Ok(bytes) => {
                    descriptor = hid_reporte::parsear(&bytes);
                    match &descriptor {
                        Some(d) => ctx.anotar(format!("hid interfaz {}: reporte de {} bytes: {}", self.interfaz, bytes.len(), d.resumen())),
                        None => ctx.anotar(format!("hid interfaz {}: el descriptor de reporte ({} bytes) no tiene campos de entrada", self.interfaz, bytes.len())),
                    }
                }
                Err(e) => ctx.anotar(format!("hid interfaz {}: no se pudo leer el descriptor de reporte: {}", self.interfaz, e)),
            }
        }
        let util = |d: &Option<Descriptor>| d.as_ref().is_some_and(|d| d.tiene_teclado() || d.tiene_raton() || d.tiene_consumidor());
        if !util(&descriptor) {
            if self.subclase != SUBCLASE_ARRANQUE {
                return Err(ErrorUsb::nuevo(
                    format!("HID interfaz {} sin teclado ni ratón en su descriptor de reporte", self.interfaz),
                    Causa::NoSoportado,
                ));
            }
            let protocolo = SolicitudControl::nueva(
                tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::INTERFAZ,
                solicitud::HID_FIJAR_PROTOCOLO,
                0,
                interfaz,
            );
            ctx.control(protocolo, &[], 0).map_err(|e| e.en("SET_PROTOCOL(arranque)"))?;
            let bytes = match self.protocolo {
                1 => TECLADO_ARRANQUE,
                2 => RATON_ARRANQUE,
                otro => {
                    return Err(ErrorUsb::nuevo(
                        format!("interfaz HID de arranque {} con protocolo {} (ni teclado ni ratón)", self.interfaz, otro),
                        Causa::NoSoportado,
                    ));
                }
            };
            descriptor = hid_reporte::parsear(bytes);
            self.arranque = true;
            ctx.anotar(format!("hid interfaz {}: protocolo de arranque ({})", self.interfaz, if self.protocolo == 1 { "teclado" } else { "ratón" }));
        }
        let descriptor = descriptor.ok_or_else(|| ErrorUsb::descriptor("descriptor de arranque ilegible"))?;
        let mut usa: Vec<&str> = Vec::new();
        if descriptor.tiene_teclado() {
            usa.push("teclado");
        }
        if descriptor.tiene_raton() {
            usa.push("raton");
        }
        if descriptor.tiene_consumidor() {
            usa.push("multimedia");
        }
        self.usa = usa.join("+");
        let largo = self.largo_endpoint.max(descriptor.largo_maximo.min(1024)).max(8);
        self.descriptor = Some(descriptor);
        // Reposo infinito: el teclado solo manda reportes cuando algo cambia.
        let reposo = SolicitudControl::nueva(
            tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::INTERFAZ,
            solicitud::HID_FIJAR_REPOSO,
            0,
            interfaz,
        );
        if let Err(e) = ctx.control(reposo, &[], 0) {
            ctx.anotar(format!("hid interfaz {}: SET_IDLE no se aceptó (se sigue): {}", self.interfaz, e));
        }
        ctx.armar_periodica(self.endpoint, largo)
    }

    fn completada(&mut self, ctx: &mut dyn ContextoClase, c: Completada) {
        if !c.bien() {
            self.errores += 1;
            if self.errores <= MAX_ERRORES_ANOTADOS {
                ctx.anotar(format!("hid interfaz {}: la transferencia terminó con {}", self.interfaz, c.texto()));
            }
            return;
        }
        self.errores = 0;
        self.procesar(ctx, &c.datos);
    }

    fn plazo(&self) -> Option<Instante> {
        self.repeticion.as_ref().map(|r| r.proximo)
    }

    fn tic(&mut self, ctx: &mut dyn ContextoClase, ahora: Instante) {
        let (pagina, codigo) = match &mut self.repeticion {
            Some(r) if r.proximo <= ahora => {
                r.proximo = r.proximo.mas(INTERVALO_REPETICION);
                if r.proximo <= ahora {
                    // Si el servicio se atrasó, no se repiten las que faltaron.
                    r.proximo = ahora.mas(INTERVALO_REPETICION);
                }
                (r.pagina, r.codigo)
            }
            _ => return,
        };
        let modificadores = self
            .anteriores
            .iter()
            .flat_map(|(_, teclas)| teclas.iter())
            .filter(|(p, c)| *p == usb::pagina::TECLADO && (0xe0..=0xe7).contains(c))
            .fold(0u8, |m, (_, c)| m | (1 << (c - 0xe0)));
        Hid::tecla(ctx, pagina, codigo, estado_tecla::REPETIDA, modificadores);
    }

    fn luces_que_tiene(&self) -> u8 {
        match &self.descriptor {
            Some(d) if d.tiene_teclado() => if self.arranque { 0x1f } else { d.luces_que_tiene() },
            _ => 0,
        }
    }

    /// Enciende las luces del teclado que estén en `luces` (bit 0 Bloq Num,
    /// 1 Bloq Mayús, 2 Bloq Despl, 3 Composición, 4 Kana: los usos 1 a 5 de la
    /// página de LED) y apaga las demás.
    fn luces(&mut self, ctx: &mut dyn ContextoClase, luces: u8) -> Option<R<()>> {
        if self.luces_que_tiene() == 0 {
            return None;
        }
        let d = self.descriptor.as_ref()?;
        // En el protocolo de arranque el informe es siempre un byte sin número.
        let (id, informe) = if self.arranque { (0, alloc::vec![luces & 0x1f]) } else { d.informe_de_luces(luces)? };
        let pedido = SolicitudControl::nueva(
            tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::INTERFAZ,
            solicitud::HID_FIJAR_REPORTE,
            INFORME_SALIDA | u16::from(id),
            u16::from(self.interfaz),
        );
        Some(ctx.control(pedido, &informe, 0).map(drop))
    }

    fn desconectado(&mut self, ctx: &mut dyn ContextoClase) {
        // Lo que seguía presionado se suelta, para que nadie se quede con una tecla pegada.
        let anteriores = core::mem::take(&mut self.anteriores);
        for (_, teclas) in anteriores {
            for (pagina, codigo) in teclas {
                Hid::tecla(ctx, pagina, codigo, estado_tecla::SOLTADA, 0);
            }
        }
        self.repeticion = None;
        if self.botones != 0 {
            let mut e = Hid::evento(ctx, tipo_evento::RATON);
            e.cambiados = self.botones;
            e.botones = 0;
            self.botones = 0;
            ctx.publicar(e);
        }
    }
}
