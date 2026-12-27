//! El controlador PQI: arranque por SIS, colas de administración y de trabajo,
//! envío, respuestas, sucesos, reinicio y apagado.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use biblioteca::tiempo::monotonico;
use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, Sentido};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Registros, Tramo, Vectores, dma};
use controlador::{Avisos, Causa, Con, Fallo};
use hba::util::{le16, le32, le64, pon_bytes, pon16, pon32, pon64, u8_en};
use hba::{Adaptador, Final, Hallado, Hecho, Pedido};
use scsi::Resultado;

use crate::registros::{ciss, error, iu, pqi, sis};
use crate::topologia;

/// Órdenes de datos a la vez.
const MAXIMO_DATOS: u32 = 128;
const MAXIMO_TRAMOS: usize = 128;
/// Elementos de la cola de entrada que puede ocupar una orden.
const MAXIMO_ELEMENTOS: usize = 4;
const BYTES_CADENA: usize = MAXIMO_TRAMOS * 16;
const BYTES_PROPIO: usize = 32 * 1024;
const LATIDO_NS: i64 = 30_000_000_000;

// Las colas, todas en un bloque.
const A_IQ: usize = 0;
const A_OQ: usize = A_IQ + iu::COLA_ADMIN_IQ * iu::ELEMENTO_ADMIN;
const A_IQ_CI: usize = A_OQ + iu::COLA_ADMIN_OQ * iu::ELEMENTO_ADMIN;
const A_OQ_PI: usize = A_IQ_CI + 64;
const IQ_CI: usize = A_OQ_PI + 64;
const OQ_PI: usize = IQ_CI + 4;
const SUCESOS_PI: usize = OQ_PI + 4;
const SUCESOS: usize = IQ_CI + 64;
const IQ: usize = SUCESOS + iu::COLA_SUCESOS * iu::ELEMENTO_SUCESO;
const MAXIMO_IQ: usize = MAXIMO_DATOS as usize * MAXIMO_ELEMENTOS + 8;
const OQ: usize = IQ + MAXIMO_IQ * iu::ELEMENTO_IQ;
const MAXIMO_OQ: usize = MAXIMO_DATOS as usize + 9;
const BYTES_COLAS: usize = OQ + MAXIMO_OQ * iu::ELEMENTO_OQ;

const COLA_SUCESOS_ID: u16 = 1;
const COLA_ENTRADA_ID: u16 = 1;
const COLA_SALIDA_ID: u16 = 2;

/// Lo que dijo el firmware en el modo SIS.
#[derive(Clone, Copy, Default)]
struct Capacidades {
    tramos: u32,
    transferencia: u32,
    ordenes: u32,
    tabla: u32,
    largo_tabla: u32,
}

#[derive(Clone, Copy, Default)]
struct Ranura {
    dentro: bool,
    largo: u32,
}

/// Dónde se escribe cada índice (desplazamientos en el BAR).
#[derive(Clone, Copy, Default)]
struct Timbres {
    admin_pi: usize,
    admin_ci: usize,
    entrada_pi: usize,
    salida_ci: usize,
    sucesos_ci: usize,
}

#[derive(Clone, Copy, Default)]
struct Indices {
    admin_pi: usize,
    admin_ci: usize,
    entrada_pi: usize,
    salida_ci: usize,
    sucesos_ci: usize,
}

pub struct Pqi {
    aparato: Aparato,
    reg: Registros,
    vectores: Vectores,
    dma: Dma,
    colas: Coherente,
    errores: Coherente,
    base: Coherente,
    cadenas: Coherente,
    propio: Coherente,
    capacidades: Capacidades,
    aquietar: bool,
    datos: u16,
    elementos_orden: usize,
    cola_entrada: usize,
    cola_salida: usize,
    timbres: Timbres,
    indices: Indices,
    ranuras: Vec<Ranura>,
    sueltas: Vec<(u16, Final)>,
    /// La clave de cada cosa presentada y su dirección de 8 bytes.
    destinos: BTreeMap<u64, [u8; 8]>,
    cambiaron: bool,
    roto: Option<String>,
    /// Registro del contador de latido.
    latido: Option<usize>,
    latido_valor: u32,
    latido_en: i64,
    actividad_en: i64,
    ausente: bool,
    apagado: bool,
    version: String,
}

impl Pqi {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, diario: &mut Diario) -> Result<Pqi, Fallo> {
        let (_, reg) = Registros::primero(&aparato, pqi::BASE + pqi::BYTES)?;
        let dma = Dma::nuevo(&aparato, 64)?;
        let total = MAXIMO_DATOS as usize + 1;
        let colas = dma.coherente(BYTES_COLAS)?;
        let errores = dma.coherente(total * error::BYTES)?;
        let base = dma.coherente(sis::BYTES_BASE)?;
        let cadenas = dma.coherente(total * BYTES_CADENA)?;
        let propio = dma.coherente(BYTES_PROPIO)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        let mut p = Pqi {
            aparato,
            reg,
            vectores,
            dma,
            colas,
            errores,
            base,
            cadenas,
            propio,
            capacidades: Capacidades::default(),
            aquietar: false,
            datos: 0,
            elementos_orden: 1,
            cola_entrada: 0,
            cola_salida: 0,
            timbres: Timbres::default(),
            indices: Indices::default(),
            ranuras: Vec::new(),
            sueltas: Vec::new(),
            destinos: BTreeMap::new(),
            cambiaron: false,
            roto: None,
            latido: None,
            latido_valor: 0,
            latido_en: 0,
            actividad_en: 0,
            ausente: false,
            apagado: false,
            version: String::new(),
        };
        p.arrancar(diario)?;
        Ok(p)
    }

    // --- Modo SIS ------------------------------------------------------------------------

    fn en_panico(&self) -> Option<Fallo> {
        let estado = self.reg.leer32(sis::ESTADO);
        (estado != u32::MAX && estado & sis::PANICO != 0).then(|| {
            Fallo::protocolo(format!(
                "el firmware entró en pánico: estado {:#x}, código {:#010x}",
                estado,
                self.reg.leer32(sis::BUZON + 7 * 4)
            ))
        })
    }

    /// Toca un bit del timbre y espera a que el firmware lo apague.
    fn timbre(&self, bit: u32, que: &str) -> Result<(), Fallo> {
        self.reg.escribir32(sis::TIMBRE_AL_CHIP, bit);
        espera::pausa_ms(1);
        espera::exigir(que, 30_000_000, || self.reg.leer32(sis::TIMBRE_AL_CHIP) & bit == 0)
    }

    /// Una orden SIS. Devuelve los buzones 0 a 5.
    fn orden_sis(&self, orden: u32, parametros: [u32; 4]) -> Result<[u32; 6], Fallo> {
        self.reg.escribir32(sis::BUZON, orden);
        for (i, v) in parametros.iter().enumerate() {
            self.reg.escribir32(sis::BUZON + 4 * (i + 1), *v);
        }
        self.reg.escribir32(sis::LIMPIAR_TIMBRE_AL_HOST, sis::ORDEN_HECHA);
        self.reg.escribir32(sis::MASCARA, u32::MAX);
        espera::pausa_ms(1);
        self.reg.asentar(sis::MASCARA);
        self.reg.escribir32(sis::TIMBRE_AL_CHIP, sis::ORDEN_LISTA);
        espera::exigir(&format!("la orden SIS {:#x}", orden), 30_000_000, || {
            self.reg.leer32(sis::TIMBRE_AL_HOST) & sis::ORDEN_HECHA != 0
        })?;
        let mut b = [0u32; 6];
        for (i, v) in b.iter_mut().enumerate() {
            *v = self.reg.leer32(sis::BUZON + 4 * i);
        }
        if b[0] != sis::BIEN {
            return Err(Fallo::protocolo(format!("la orden SIS {:#x} contestó {:#x}", orden, b[0])));
        }
        Ok(b)
    }

    /// Reinicio PQI: corta todo DMA y todas las colas.
    fn reiniciar_pqi(&self) -> Result<(), Fallo> {
        if self.aquietar {
            self.timbre(sis::AQUIETAR_REINICIO, "aquietar antes del reinicio")?;
        }
        let r = pqi::BASE + pqi::REINICIO;
        self.reg.escribir32(r, pqi::REINICIO_DURO | pqi::ACCION_REINICIAR);
        let plazo = (self.reg.leer32(pqi::BASE + pqi::PLAZO_REINICIO) & 0xffff).clamp(10, 600);
        let mut panico = None;
        let listo = espera::hasta(u64::from(plazo) * 100_000, || {
            espera::pausa_ms(100);
            panico = self.en_panico();
            panico.is_some() || self.reg.leer32(r) & pqi::ACCION_MASCARA == pqi::ACCION_HECHA
        });
        match panico {
            Some(f) => Err(f),
            None if listo => Ok(()),
            None => Err(Fallo::plazo("el reinicio PQI")),
        }
    }

    /// Saca al controlador del modo PQI.
    fn volver_a_sis(&self) -> Result<(), Fallo> {
        self.reiniciar_pqi()?;
        self.timbre(sis::VOLVER_A_SIS, "volver al modo SIS")?;
        self.apuntar(false);
        Ok(())
    }

    fn apuntar(&self, en_pqi: bool) {
        let v = self.reg.leer32(sis::APUNTE) & !sis::APUNTE_EN_PQI;
        self.reg.escribir32(sis::APUNTE, v | if en_pqi { sis::APUNTE_EN_PQI } else { 0 });
        espera::pausa_ms(1);
    }

    fn esperar_firmware(&self) -> Result<(), Fallo> {
        let mut panico = None;
        let listo = espera::hasta(180_000_000, || {
            panico = self.en_panico();
            let e = self.reg.leer32(sis::ESTADO);
            panico.is_some() || (e != u32::MAX && e & sis::ARRIBA != 0)
        });
        match panico {
            Some(f) => Err(f),
            None if listo => Ok(()),
            None => Err(Fallo::plazo("que el firmware esté listo")),
        }
    }

    // --- Arranque ------------------------------------------------------------------------

    /// Deja el controlador en marcha; vale al arrancar, al despertar y después
    /// de reiniciar.
    fn arrancar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        let estado = self.reg.leer32(sis::ESTADO);
        if estado == u32::MAX {
            return Err(Fallo::ausente("el controlador"));
        }
        if self.reg.leer32(sis::APUNTE) & sis::APUNTE_EN_PQI != 0 {
            if estado & (sis::ARRIBA | sis::PANICO) == 0 {
                self.volver_a_sis().map_err(|f| f.en("sacarlo del modo en que quedó"))?;
            } else {
                self.apuntar(false);
            }
        }
        self.esperar_firmware()?;
        let b = self.orden_sis(sis::PROPIEDADES, [0; 4])?;
        let pide = sis::PIDE_SMARTARRAY | sis::PIDE_PQI;
        if b[1] & sis::PROPIEDADES_EXTENDIDAS == 0 || b[4] & pide != pide {
            return Err(Fallo::no_soportado(&format!("un firmware sin modo PQI (propiedades {:#x}, {:#x})", b[1], b[4])));
        }
        self.aquietar = b[4] & sis::SABE_AQUIETAR != 0;
        let b = self.orden_sis(sis::CAPACIDADES_PQI, [0; 4])?;
        self.capacidades = Capacidades { tramos: b[1], transferencia: b[2], ordenes: b[3], tabla: b[4], largo_tabla: b[5] };
        let datos = self.capacidades.ordenes.saturating_sub(1).min(MAXIMO_DATOS);
        if datos < 2 || self.capacidades.tramos < 2 || self.capacidades.transferencia < 4096 {
            return Err(Fallo::protocolo(format!(
                "capacidades imposibles: {} órdenes, {} tramos, {} bytes",
                self.capacidades.ordenes, self.capacidades.tramos, self.capacidades.transferencia
            )));
        }

        // El búfer de errores, un bloque por orden.
        self.errores.poner_cero(0, self.errores.largo());
        let mut base = [0u8; sis::BYTES_BASE];
        pon32(&mut base, 0, sis::REVISION_BASE);
        pon64(&mut base, 8, self.errores.bus());
        pon32(&mut base, 16, error::BYTES as u32);
        pon32(&mut base, 20, datos + 1);
        self.base.copiar_a(0, &base);
        dma::publicar();
        let dir = self.base.bus();
        self.orden_sis(sis::ESTRUCTURA_BASE, [dir as u32, (dir >> 32) as u32, sis::BYTES_BASE as u32, 0])?;

        self.esperar_modo_pqi()?;
        self.apuntar(true);
        self.crear_administracion()?;
        self.crear_colas(datos)?;
        self.ranuras.clear();
        self.ranuras.resize(usize::from(self.datos) + 1, Ranura::default());
        self.sueltas.clear();
        self.roto = None;
        self.apagado = false;

        if self.vectores.es_linea() {
            let d = pqi::BASE + pqi::LINEA_DESTAPAR;
            self.reg.escribir32(d, self.reg.leer32(d) | 1);
            self.timbre(sis::USAR_LINEA, "pasar a interrupciones de línea")?;
        } else {
            self.timbre(sis::USAR_MSIX, "pasar a MSI-X")?;
        }
        self.leer_tabla(diario)?;
        self.latido_en = monotonico();
        self.actividad_en = self.latido_en;
        if let Err(f) = self.pedir_sucesos() {
            diario.avisar(format!("no se pudieron pedir los avisos de cambios: {}", f));
        }
        match self.identificar() {
            Ok(v) => self.version = v,
            Err(f) => diario.anotar(format!("no se pudo identificar el controlador: {}", f)),
        }
        diario.anotar(format!(
            "PQI en marcha: firmware {}, {} órdenes, interrupciones {}",
            self.version,
            self.datos,
            self.vectores.nombre()
        ));
        Ok(())
    }

    fn esperar_modo_pqi(&self) -> Result<(), Fallo> {
        espera::exigir("la firma PQI", 30_000_000, || {
            self.reg.leer64(pqi::BASE + pqi::FIRMA).to_le_bytes() == pqi::FIRMA_PQI
        })?;
        espera::exigir("que PQI esté libre", 30_000_000, || self.reg.leer8(pqi::BASE + pqi::FUNCION) == pqi::LIBRE)?;
        espera::exigir("los registros PQI", 30_000_000, || self.reg.leer32(pqi::BASE + pqi::ESTADO_APARATO) == pqi::TODO_LISTO)
    }

    /// El índice que el firmware dice que se escriba en `BASE + desplazamiento`.
    fn lugar_timbre(&self, desplazamiento: u64) -> Result<usize, Fallo> {
        usize::try_from(desplazamiento)
            .ok()
            .and_then(|d| d.checked_add(pqi::BASE))
            .filter(|&d| d % 4 == 0 && d.checked_add(4).is_some_and(|f| f <= self.reg.largo()))
            .ok_or_else(|| Fallo::protocolo(format!("un índice de cola en {:#x}, fuera del BAR", desplazamiento)))
    }

    fn crear_administracion(&mut self) -> Result<(), Fallo> {
        self.colas.poner_cero(0, self.colas.largo());
        self.indices = Indices::default();
        let b = pqi::BASE;
        self.reg.escribir64(b + pqi::ADMIN_IQ, self.colas.bus_en(A_IQ));
        self.reg.escribir64(b + pqi::ADMIN_OQ, self.colas.bus_en(A_OQ));
        self.reg.escribir64(b + pqi::ADMIN_IQ_CI, self.colas.bus_en(A_IQ_CI));
        self.reg.escribir64(b + pqi::ADMIN_OQ_PI, self.colas.bus_en(A_OQ_PI));
        let cuantos = iu::COLA_ADMIN_IQ as u32 | (iu::COLA_ADMIN_OQ as u32) << 8;
        self.reg.escribir32(b + pqi::ADMIN_CUANTOS, cuantos);
        dma::publicar();
        self.reg.escribir32(b + pqi::FUNCION, pqi::CREAR_ADMIN);
        espera::exigir("crear las colas de administración", 5_000_000, || {
            espera::pausa_ms(1);
            self.reg.leer8(b + pqi::FUNCION) == pqi::LIBRE
        })?;
        self.timbres.admin_pi = self.lugar_timbre(self.reg.leer64(b + pqi::ADMIN_IQ_PI))?;
        self.timbres.admin_ci = self.lugar_timbre(self.reg.leer64(b + pqi::ADMIN_OQ_CI))?;
        Ok(())
    }

    /// Manda una orden de administración y espera su respuesta.
    fn administrar(&mut self, mut pedido: [u8; 64], que: &str) -> Result<[u8; 64], Fallo> {
        pedido[0] = iu::ADMINISTRACION;
        pon16(&mut pedido, 2, iu::LARGO_ADMIN);
        let funcion = pedido[10];
        self.colas.copiar_a(A_IQ + self.indices.admin_pi * iu::ELEMENTO_ADMIN, &pedido);
        self.indices.admin_pi = (self.indices.admin_pi + 1) % iu::COLA_ADMIN_IQ;
        dma::publicar();
        self.reg.escribir32(self.timbres.admin_pi, self.indices.admin_pi as u32);
        let mut panico = None;
        espera::hasta(60_000_000, || {
            panico = self.en_panico();
            panico.is_some() || self.colas.leer32(A_OQ_PI) as usize != self.indices.admin_ci
        });
        if let Some(f) = panico {
            return Err(f.en(que));
        }
        if self.colas.leer32(A_OQ_PI) as usize == self.indices.admin_ci {
            return Err(Fallo::plazo(que));
        }
        dma::recoger();
        let mut r = [0u8; 64];
        self.colas.copiar_de(A_OQ + self.indices.admin_ci * iu::ELEMENTO_ADMIN, &mut r);
        self.indices.admin_ci = (self.indices.admin_ci + 1) % iu::COLA_ADMIN_OQ;
        self.reg.escribir32(self.timbres.admin_ci, self.indices.admin_ci as u32);
        if r[0] != iu::R_ADMINISTRACION || le16(&r, 2) != iu::LARGO_ADMIN || r[10] != funcion || r[11] != 0 {
            return Err(Fallo::protocolo(format!("{}: respuesta {:#x}, función {:#x}, estado {:#x}", que, r[0], r[10], r[11])));
        }
        Ok(r)
    }

    fn crear_colas(&mut self, datos: u32) -> Result<(), Fallo> {
        // Lo que admite el aparato.
        let mut p = [0u8; 64];
        p[10] = iu::INFORMAR_CAPACIDAD;
        const BYTES_CAPACIDAD: usize = 576;
        self.propio.poner_cero(0, BYTES_CAPACIDAD);
        pon32(&mut p, 44, BYTES_CAPACIDAD as u32);
        pon64(&mut p, 48, self.propio.bus());
        pon32(&mut p, 56, BYTES_CAPACIDAD as u32);
        pon32(&mut p, 60, iu::TRAMO_ULTIMO);
        self.administrar(p, "pedir las capacidades")?;
        let mut c = [0u8; BYTES_CAPACIDAD];
        self.propio.copiar_de(0, &mut c);
        let entradas = usize::from(le16(&c, 16));
        let elementos_iq = usize::from(le16(&c, 18));
        let largo_iq = usize::from(le16(&c, 24)) * 16;
        let salidas = usize::from(le16(&c, 30));
        let elementos_oq = usize::from(le16(&c, 32));
        let largo_oq = usize::from(le16(&c, 36)) * 16;
        // El descriptor del protocolo SOP.
        let cruza_entrada = c[64] & 1 != 0;
        let maximo_iu = usize::from(le16(&c, 70));
        let cruza_salida = c[72] & 1 != 0;
        if entradas < 1 || salidas < 2 || largo_iq < iu::ELEMENTO_IQ || largo_oq < iu::ELEMENTO_OQ {
            return Err(Fallo::protocolo(format!(
                "colas insuficientes: {} de entrada de {} bytes, {} de salida de {} bytes",
                entradas, largo_iq, salidas, largo_oq
            )));
        }
        if maximo_iu < iu::ELEMENTO_IQ || !cruza_entrada || cruza_salida {
            return Err(Fallo::no_soportado(&format!(
                "unidades de información de {} bytes (cruzan elementos: entrada {}, salida {})",
                maximo_iu, cruza_entrada, cruza_salida
            )));
        }
        self.elementos_orden = (maximo_iu / iu::ELEMENTO_IQ).min(MAXIMO_ELEMENTOS);
        let mut datos = (datos as usize)
            .min(elementos_iq.saturating_sub(8) / self.elementos_orden)
            .min(elementos_oq.saturating_sub(9));
        if datos < 2 {
            return Err(Fallo::protocolo(format!("colas de {} y {} elementos", elementos_iq, elementos_oq)));
        }
        datos = datos.min(MAXIMO_DATOS as usize);
        self.datos = datos as u16;
        self.cola_entrada = datos * self.elementos_orden + 8;
        self.cola_salida = datos + 9;

        // La cola de sucesos.
        let r = self.crear_salida(COLA_SUCESOS_ID, SUCESOS, SUCESOS_PI, iu::COLA_SUCESOS, iu::ELEMENTO_SUCESO)?;
        self.timbres.sucesos_ci = r;
        // La de entrada.
        let mut p = [0u8; 64];
        p[10] = iu::CREAR_IQ;
        pon16(&mut p, 12, COLA_ENTRADA_ID);
        pon64(&mut p, 16, self.colas.bus_en(IQ));
        pon64(&mut p, 24, self.colas.bus_en(IQ_CI));
        pon16(&mut p, 32, self.cola_entrada as u16);
        pon16(&mut p, 34, (iu::ELEMENTO_IQ / 16) as u16);
        let r = self.administrar(p, "crear la cola de entrada")?;
        self.timbres.entrada_pi = self.lugar_timbre(le64(&r, 16))?;
        let r = self.crear_salida(COLA_SALIDA_ID, OQ, OQ_PI, self.cola_salida, iu::ELEMENTO_OQ)?;
        self.timbres.salida_ci = r;
        Ok(())
    }

    fn crear_salida(&mut self, id: u16, donde: usize, pi: usize, elementos: usize, largo: usize) -> Result<usize, Fallo> {
        let mut p = [0u8; 64];
        p[10] = iu::CREAR_OQ;
        pon16(&mut p, 12, id);
        pon64(&mut p, 16, self.colas.bus_en(donde));
        pon64(&mut p, 24, self.colas.bus_en(pi));
        pon16(&mut p, 32, elementos as u16);
        pon16(&mut p, 34, (largo / 16) as u16);
        // Protocolo SOP (0) y mensaje de interrupción 0.
        let r = self.administrar(p, "crear una cola de salida")?;
        self.lugar_timbre(le64(&r, 16))
    }

    /// La tabla de configuración: de ella sale el latido.
    fn leer_tabla(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.latido = None;
        let (base, largo) = (self.capacidades.tabla as usize, self.capacidades.largo_tabla as usize);
        if largo == 0 {
            return Ok(());
        }
        if base % 4 != 0 || largo < 16 || base.checked_add(largo).is_none_or(|f| f > self.reg.largo()) {
            diario.avisar(format!("tabla de configuración en {:#x} de {} bytes, fuera del BAR: sin latido", base, largo));
            return Ok(());
        }
        let mut seccion = self.reg.leer32(base + 8) as usize;
        // Las secciones ocupan al menos 4 bytes: no puede haber más vueltas.
        for _ in 0..largo / 4 {
            if seccion == 0 || seccion % 4 != 0 || seccion + 8 > largo {
                break;
            }
            let cabecera = self.reg.leer32(base + seccion);
            // Sección 4: latido.
            if cabecera & 0xffff == 4 {
                self.latido = Some(base + seccion + 4);
                self.latido_valor = self.reg.leer32(base + seccion + 4);
            }
            seccion = (cabecera >> 16) as usize;
        }
        Ok(())
    }

    // --- Envío y respuestas -----------------------------------------------------------

    /// Deja una unidad de información en la cola de entrada.
    fn meter(&mut self, unidad: &[u8]) -> Result<(), FalloOrden> {
        let n = self.cola_entrada;
        let ci = self.colas.leer32(IQ_CI) as usize;
        if ci >= n {
            self.roto = Some(format!("índice de consumo de entrada {} de {}", ci, n));
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, "la cola de entrada está dañada"));
        }
        let usados = (self.indices.entrada_pi + n - ci) % n;
        let cuantos = unidad.len().div_ceil(iu::ELEMENTO_IQ);
        if cuantos > n - 1 - usados {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, "la cola de entrada está llena"));
        }
        for (i, trozo) in unidad.chunks(iu::ELEMENTO_IQ).enumerate() {
            let e = (self.indices.entrada_pi + i) % n;
            self.colas.copiar_a(IQ + e * iu::ELEMENTO_IQ, trozo);
        }
        self.indices.entrada_pi = (self.indices.entrada_pi + cuantos) % n;
        dma::publicar();
        self.reg.escribir32(self.timbres.entrada_pi, self.indices.entrada_pi as u32);
        Ok(())
    }

    /// Arma una orden SCSI por el camino del firmware.
    fn armar(&self, ranura: usize, lun: &[u8; 8], cdb: &[u8], tramos: &[Tramo], largo: u32, sentido: Sentido) -> Vec<u8> {
        let caben = (self.elementos_orden * iu::ELEMENTO_IQ - 64) / 16;
        let dentro = if tramos.len() <= caben { tramos.len() } else { caben };
        let mut b = vec![0u8; 64 + 16 * dentro];
        b[0] = iu::RAID;
        pon16(&mut b, 2, (60 + 16 * dentro) as u16);
        pon16(&mut b, 4, COLA_SALIDA_ID);
        pon16(&mut b, 8, ranura as u16);
        pon32(&mut b, 12, largo);
        pon_bytes(&mut b, 16, lun);
        b[26] = match sentido {
            Sentido::Ninguno => iu::DE_DATOS_NINGUNA,
            Sentido::AlAparato => iu::AL_APARATO,
            Sentido::DelAparato => iu::DEL_APARATO,
        };
        pon16(&mut b, 27, ranura as u16);
        pon_bytes(&mut b, 32, &cdb[..cdb.len().min(16)]);
        let encadena = tramos.len() > caben;
        let directos = if encadena { caben.saturating_sub(1) } else { tramos.len() };
        let poner = |b: &mut [u8], d: usize, t: &Tramo, banderas: u32| {
            pon64(b, d, t.bus);
            pon32(b, d + 8, t.largo as u32);
            pon32(b, d + 12, banderas);
        };
        for (i, t) in tramos.iter().take(directos).enumerate() {
            let fin = if i + 1 == tramos.len() { iu::TRAMO_ULTIMO } else { 0 };
            poner(&mut b, 64 + 16 * i, t, fin);
        }
        if encadena {
            b[26] |= iu::PARCIAL;
            let cadena = ranura * BYTES_CADENA;
            let d = 64 + 16 * directos;
            pon64(&mut b, d, self.cadenas.bus_en(cadena));
            pon32(&mut b, d + 8, (16 * (tramos.len() - directos)) as u32);
            pon32(&mut b, d + 12, iu::TRAMO_CADENA);
            for (i, t) in tramos.iter().enumerate().skip(directos) {
                let mut e = [0u8; 16];
                let fin = if i + 1 == tramos.len() { iu::TRAMO_ULTIMO } else { 0 };
                poner(&mut e, 0, t, fin);
                self.cadenas.copiar_a(cadena + 16 * (i - directos), &e);
            }
        }
        b
    }

    /// Lo que dice el bloque de error de una orden.
    fn error_de(&self, indice: usize, largo: u32) -> Final {
        let mut b = [0u8; error::BYTES];
        self.errores.copiar_de(indice * error::BYTES, &mut b);
        let resultado = u8_en(&b, error::RESULTADO_SALIDA);
        let estado = u8_en(&b, error::ESTADO_SCSI);
        let mut n = usize::from(le16(&b, error::LARGO_SENTIDO));
        if n == 0 {
            n = usize::from(le16(&b, error::LARGO_RESPUESTA));
        }
        let n = n.min(error::BYTES - error::DATOS);
        let sentido = b[error::DATOS..error::DATOS + n].to_vec();
        let fallo = |c: ClaseFallo, que: &str| {
            Final::Fallo(FalloOrden::nuevo(c, format!("el controlador: {} (resultado {:#x}, estado SCSI {:#x})", que, resultado, estado)))
        };
        match resultado {
            error::BIEN => Final::Scsi(Resultado { estado, sentido, resto: 0 }),
            error::DE_MENOS => {
                let resto = largo.saturating_sub(le32(&b, error::TRANSFERIDO));
                Final::Scsi(Resultado { estado, sentido, resto })
            }
            error::DE_MAS => fallo(ClaseFallo::Aparato, "la unidad mandó datos de más"),
            error::PROTOCOLO => fallo(ClaseFallo::Enlace, "error de protocolo"),
            error::HARDWARE => fallo(ClaseFallo::Aparato, "error de hardware"),
            error::ABORTADA_SIN_PEDIRLO => Final::Repetir,
            error::ABORTADA => fallo(ClaseFallo::Cancelada, "orden abortada"),
            error::PLAZO => fallo(ClaseFallo::Plazo, "venció en el controlador"),
            _ => fallo(ClaseFallo::Aparato, "no pudo con la orden"),
        }
    }

    /// Vacía la cola de salida y la de sucesos.
    fn cosechar(&mut self) {
        if self.cola_salida == 0 || self.apagado {
            return;
        }
        // Nunca más vueltas que elementos hay.
        let mut hubo = false;
        for _ in 0..self.cola_salida {
            let pi = self.colas.leer32(OQ_PI) as usize;
            if pi >= self.cola_salida {
                self.roto = Some(format!("índice de producción de salida {} de {}", pi, self.cola_salida));
                break;
            }
            let ci = self.indices.salida_ci;
            if pi == ci {
                break;
            }
            dma::recoger();
            let mut r = [0u8; iu::ELEMENTO_OQ];
            self.colas.copiar_de(OQ + ci * iu::ELEMENTO_OQ, &mut r);
            self.indices.salida_ci = (ci + 1) % self.cola_salida;
            hubo = true;
            let n = usize::from(le16(&r, 8));
            let Some(ranura) = self.ranuras.get(n).copied().filter(|x| x.dentro) else {
                self.roto = Some(format!("respuesta a la orden {}, que no estaba dentro", n));
                continue;
            };
            let fin = match r[0] {
                iu::R_BIEN | iu::R_GESTION => Final::Scsi(Resultado::default()),
                // Solo lo pide una orden propia: el código va como estado.
                iu::R_TMF => Final::Scsi(Resultado { estado: r[15], ..Resultado::default() }),
                iu::R_ERROR => {
                    let indice = usize::from(le16(&r, 10));
                    if indice >= self.ranuras.len() {
                        self.roto = Some(format!("bloque de error {} fuera del búfer", indice));
                        continue;
                    }
                    self.error_de(indice, ranura.largo)
                }
                tipo => {
                    self.roto = Some(format!("respuesta de tipo {:#x} inesperada", tipo));
                    continue;
                }
            };
            self.ranuras[n].dentro = false;
            self.sueltas.push((n as u16, fin));
        }
        if hubo {
            self.actividad_en = monotonico();
            self.reg.escribir32(self.timbres.salida_ci, self.indices.salida_ci as u32);
        }
        self.atender_sucesos();
    }

    fn atender_sucesos(&mut self) {
        for _ in 0..iu::COLA_SUCESOS {
            let pi = self.colas.leer32(SUCESOS_PI) as usize;
            if pi >= iu::COLA_SUCESOS {
                self.roto = Some(format!("índice de la cola de sucesos {}", pi));
                return;
            }
            let ci = self.indices.sucesos_ci;
            if pi == ci {
                return;
            }
            dma::recoger();
            let mut s = [0u8; iu::ELEMENTO_SUCESO];
            self.colas.copiar_de(SUCESOS + ci * iu::ELEMENTO_SUCESO, &mut s);
            self.indices.sucesos_ci = (ci + 1) % iu::COLA_SUCESOS;
            self.reg.escribir32(self.timbres.sucesos_ci, self.indices.sucesos_ci as u32);
            if !iu::SUCESOS.contains(&s[8]) {
                continue;
            }
            self.cambiaron = true;
            if s[9] & 0x80 != 0 {
                let mut a = [0u8; 16];
                a[0] = iu::RECONOCER_SUCESO;
                pon16(&mut a, 2, 12);
                pon16(&mut a, 4, COLA_SALIDA_ID);
                a[8] = s[8];
                pon_bytes(&mut a, 10, &s[10..16]);
                if let Err(f) = self.meter(&a) {
                    self.roto = Some(format!("no se pudo reconocer un suceso: {}", f));
                }
            }
        }
    }

    // --- Órdenes propias -----------------------------------------------------------------

    /// La ranura de las órdenes propias, si está libre.
    fn libre_propia(&self) -> Result<usize, Fallo> {
        let n = usize::from(self.datos);
        match self.ranuras.get(n) {
            Some(r) if !r.dentro => Ok(n),
            _ => Err(Fallo::nuevo(Causa::Lleno, "la orden propia anterior sigue dentro")),
        }
    }

    /// Manda una unidad de información propia (con la ranura propia ya puesta
    /// en ella) y espera su fin.
    fn enviar_propia(&mut self, unidad: &[u8], largo: u32, que: &str) -> Result<Final, Fallo> {
        let n = self.libre_propia()?;
        self.ranuras[n] = Ranura { dentro: true, largo };
        if let Err(f) = self.meter(unidad) {
            self.ranuras[n].dentro = false;
            return Err(Fallo::protocolo(format!("{}: {}", que, f)));
        }
        let mut fin = None;
        espera::hasta(30_000_000, || {
            self.cosechar();
            if let Some(i) = self.sueltas.iter().position(|(r, _)| usize::from(*r) == n) {
                fin = Some(self.sueltas.remove(i).1);
            }
            fin.is_some() || self.roto.is_some()
        });
        fin.ok_or_else(|| match &self.roto {
            Some(r) => Fallo::protocolo(format!("{}: {}", que, r)),
            None => Fallo::plazo(que),
        })
    }

    /// Una orden SCSI propia sobre el búfer propio.
    fn propia(&mut self, lun: &[u8; 8], cdb: &[u8], largo: usize, sentido: Sentido) -> Result<(), Fallo> {
        if largo > BYTES_PROPIO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} bytes en una orden propia", largo)));
        }
        let que = cdb.first().copied().unwrap_or(0);
        let tramos = [Tramo { bus: self.propio.bus(), largo }];
        let tramos: &[Tramo] = if largo == 0 { &[] } else { &tramos };
        for _ in 0..4 {
            let n = self.libre_propia()?;
            let unidad = self.armar(n, lun, cdb, tramos, largo as u32, sentido);
            match self.enviar_propia(&unidad, largo as u32, &format!("la orden propia {:02x}", que))? {
                Final::Scsi(r) if r.estado == scsi::estado::BIEN => return Ok(()),
                Final::Scsi(r) if scsi::Sentido::leer(&r.sentido).is_some_and(|s| s.clave == scsi::sentido::clave::ATENCION) => {}
                Final::Scsi(r) => {
                    let texto = scsi::unidad::fallo_de("orden propia", &r);
                    return Err(Fallo::protocolo(format!("{:02x}: {}", que, texto)));
                }
                Final::Fallo(f) => return Err(Fallo::protocolo(format!("{:02x}: {}", que, f))),
                Final::Repetir => {}
            }
        }
        Err(Fallo::protocolo("la orden propia no salió tras cuatro intentos"))
    }

    /// Una orden propia que lee de `lun` hasta llenar `destino`; lo que no
    /// llegue queda en cero.
    pub fn leer(&mut self, lun: &[u8; 8], cdb: &[u8], destino: &mut [u8]) -> Result<(), Fallo> {
        let largo = destino.len();
        if largo > BYTES_PROPIO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} bytes en una orden propia", largo)));
        }
        self.propio.poner_cero(0, largo);
        self.propia(lun, cdb, largo, Sentido::DelAparato)?;
        self.propio.copiar_de(0, destino);
        Ok(())
    }

    /// Pide que los cambios de discos y volúmenes lleguen a la cola de sucesos.
    fn pedir_sucesos(&mut self) -> Result<(), Fallo> {
        const BYTES: usize = 4 + 255 * 4;
        let gestion = |p: &Pqi, tipo: u8, ranura: usize| {
            let mut b = [0u8; 32];
            b[0] = tipo;
            pon16(&mut b, 2, 28);
            pon16(&mut b, 4, COLA_SALIDA_ID);
            pon16(&mut b, 8, ranura as u16);
            pon32(&mut b, 12, BYTES as u32);
            pon64(&mut b, 16, p.propio.bus());
            pon32(&mut b, 24, BYTES as u32);
            pon32(&mut b, 28, iu::TRAMO_ULTIMO);
            b
        };
        self.propio.poner_cero(0, BYTES);
        let n = self.libre_propia()?;
        let pedido = gestion(self, iu::PEDIR_SUCESOS, n);
        if !matches!(self.enviar_propia(&pedido, BYTES as u32, "pedir los tipos de suceso")?, Final::Scsi(r) if r.estado == 0) {
            return Err(Fallo::protocolo("el firmware no dio sus tipos de suceso"));
        }
        let mut c = [0u8; BYTES];
        self.propio.copiar_de(0, &mut c);
        for i in 0..usize::from(c[2]) {
            let d = 4 + 4 * i;
            let cola = if iu::SUCESOS.contains(&u8_en(&c, d)) { COLA_SUCESOS_ID } else { 0 };
            pon16(&mut c, d + 2, cola);
        }
        self.propio.copiar_a(0, &c);
        let pedido = gestion(self, iu::FIJAR_SUCESOS, n);
        if !matches!(self.enviar_propia(&pedido, BYTES as u32, "fijar los sucesos")?, Final::Scsi(r) if r.estado == 0) {
            return Err(Fallo::protocolo("el firmware no aceptó los sucesos"));
        }
        Ok(())
    }

    fn identificar(&mut self) -> Result<String, Fallo> {
        let mut b = vec![0u8; 357];
        let mut cdb = [0u8; 16];
        cdb[0] = ciss::BMIC_LEER;
        cdb[6] = ciss::IDENTIFICAR_CONTROLADOR;
        cdb[7..9].copy_from_slice(&(b.len() as u16).to_be_bytes());
        self.leer(&[0; 8], &cdb, &mut b)?;
        let corta: String = b[5..9].iter().filter(|c| c.is_ascii_graphic()).map(|&c| char::from(c)).collect();
        Ok(format!("{}-{}", corta, le16(&b, 190)))
    }

    // --- Lo que ve la topología ------------------------------------------------------

    pub fn tramos_maximos(&self) -> u32 {
        self.capacidades.tramos.min(MAXIMO_TRAMOS as u32)
    }

    pub fn sectores_maximos(&self) -> u32 {
        (self.capacidades.transferencia / 512).clamp(8, 2048)
    }

    pub fn ranuras_de_datos(&self) -> u16 {
        self.datos
    }

    pub fn poner_destinos(&mut self, destinos: BTreeMap<u64, [u8; 8]>) {
        self.destinos = destinos;
    }
}

impl Adaptador for Pqi {
    fn dma(&self) -> Dma {
        self.dma.clone()
    }

    fn modo_interrupcion(&self) -> ModoInterrupcion {
        self.vectores.modo()
    }

    fn ranuras(&self) -> u16 {
        self.datos.max(2)
    }

    fn mandar(&mut self, p: &Pedido<'_>) -> Result<(), FalloOrden> {
        let n = usize::from(p.ranura);
        if self.apagado || n >= usize::from(self.datos) || self.ranuras.get(n).is_none_or(|r| r.dentro) {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, format!("la ranura {} no está libre", n)));
        }
        if p.cdb.len() > 16 {
            return Err(FalloOrden::no_soportado("un CDB de más de 16 bytes en este controlador"));
        }
        if p.tramos.len() > self.tramos_maximos() as usize {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} tramos en una orden", p.tramos.len())));
        }
        let Some(lun) = self.destinos.get(&p.destino).copied() else {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, "el controlador ya no la presenta"));
        };
        let unidad = self.armar(n, &lun, p.cdb, p.tramos, p.largo, p.direccion);
        self.ranuras[n] = Ranura { dentro: true, largo: p.largo };
        let r = self.meter(&unidad);
        if r.is_err() {
            self.ranuras[n].dentro = false;
        }
        r
    }

    fn recoger(&mut self, hechos: &mut Vec<Hecho>) {
        self.cosechar();
        let datos = self.datos;
        // Una propia que llegó tarde no le interesa a nadie.
        hechos.extend(self.sueltas.drain(..).filter(|(r, _)| *r < datos).map(|(ranura, fin)| Hecho { ranura, fin }));
    }

    fn atender(&mut self, numero: u32) {
        if self.vectores.es_linea() {
            // La línea baja al consumir las respuestas.
            self.cosechar();
        }
        let _ = self.vectores.confirmar(numero);
    }

    fn revisar(&mut self) -> Result<(), Fallo> {
        if self.reg.leer32(sis::ESTADO) == u32::MAX {
            self.ausente = true;
            return Ok(());
        }
        if self.apagado {
            return Ok(());
        }
        if let Some(f) = self.en_panico() {
            return Err(f);
        }
        if let Some(r) = &self.roto {
            return Err(Fallo::protocolo(r.clone()));
        }
        if let Some(registro) = self.latido {
            let ahora = monotonico();
            if ahora.saturating_sub(self.latido_en) >= LATIDO_NS && ahora.saturating_sub(self.actividad_en) >= LATIDO_NS {
                let valor = self.reg.leer32(registro);
                if valor == self.latido_valor {
                    return Err(Fallo::protocolo(format!("el firmware está colgado: el latido sigue en {:#x}", valor)));
                }
                self.latido_valor = valor;
                self.latido_en = ahora;
            }
        }
        Ok(())
    }

    fn cambios(&mut self) -> bool {
        core::mem::take(&mut self.cambiaron)
    }

    fn listar(&mut self) -> Result<Vec<Hallado>, Fallo> {
        topologia::listar(self)
    }

    fn reiniciar_destino(&mut self, destino: u64) -> Result<(), Fallo> {
        let lun = self.destinos.get(&destino).copied().ok_or_else(|| Fallo::ausente("la unidad"))?;
        let n = self.libre_propia()?;
        let mut b = [0u8; 32];
        b[0] = iu::TMF;
        pon16(&mut b, 2, 28);
        pon16(&mut b, 4, COLA_SALIDA_ID);
        pon16(&mut b, 8, n as u16);
        pon_bytes(&mut b, 16, &lun);
        b[30] = iu::REINICIAR_LUN;
        match self.enviar_propia(&b, 0, "reiniciar la unidad")? {
            Final::Scsi(r) if r.estado == iu::TMF_HECHA || r.estado == iu::TMF_LOGRADA => Ok(()),
            Final::Scsi(r) => Err(Fallo::protocolo(format!("el reinicio de la unidad contestó {:#x}", r.estado))),
            Final::Fallo(f) => Err(Fallo::protocolo(format!("reiniciar la unidad: {}", f))),
            Final::Repetir => Err(Fallo::protocolo("reiniciar la unidad: el controlador pide repetir")),
        }
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        let mut diario = Diario::nuevo("smartpqi");
        if let Err(f) = self.volver_a_sis() {
            // Sin reinicio ordenado: el reinicio suave del chip.
            diario.avisar(format!("el reinicio PQI falló ({}); reinicio suave", f));
            self.reg.escribir32(sis::TIMBRE_AL_CHIP, sis::REINICIO_SUAVE);
            espera::pausa_ms(5000);
        }
        self.arrancar(&mut diario)
    }

    fn vaciar_cache(&mut self) -> Result<(), Fallo> {
        const BYTES: usize = 32;
        let mut cdb = [0u8; 16];
        cdb[0] = ciss::BMIC_ESCRIBIR;
        cdb[6] = ciss::VACIAR_CACHE;
        cdb[7..9].copy_from_slice(&(BYTES as u16).to_be_bytes());
        // Todo en cero: solo vaciar, sin anunciar un apagado.
        self.propio.poner_cero(0, BYTES);
        self.propia(&[0; 8], &cdb, BYTES, Sentido::AlAparato)
    }

    fn suspender(&mut self) {
        self.apagar();
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        let mut diario = Diario::nuevo("smartpqi");
        self.arrancar(&mut diario)?;
        Ok(true)
    }

    fn apagar(&mut self) {
        if self.apagado || self.ausente {
            return;
        }
        // Si no vuelve, igual se le quita el bus maestro.
        let _ = self.volver_a_sis();
        self.apagado = true;
        let _ = self.aparato.bus_maestro(false);
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!(
            "Microchip SmartPQI: firmware {}, {} órdenes, interrupciones {}; {} unidades presentadas",
            self.version,
            self.datos,
            self.vectores.nombre(),
            self.destinos.len()
        )
    }
}
