//! Una sesión de codificación H.265 en el codificador de UVD (Polaris y VegaM):
//! perfil principal de 8 bits, bloques de 64, cuadros I y P con una
//! referencia. El firmware codifica las rebanadas; las cabeceras VPS, SPS y
//! PPS y la plantilla de la cabecera de rebanada se escriben aquí.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::{Codificado, Tasa};
use controlador::{Causa, Fallo};
use video_flujo::bits::Escritor;

use super::codificador::{CUADROS_POR_SEGUNDO, Control, Origen, Tanda, direccion};
use super::memoria::Zona;
use super::uvd::Uvd;
use crate::memoria::Gmc;

const INFORMACION: u32 = 0x01;
const TAREA: u32 = 0x02;
const SESION: u32 = 0x03;
const CAPAS: u32 = 0x04;
const CAPA: u32 = 0x05;
const REBANADAS: u32 = 0x06;
const DETALLES: u32 = 0x07;
const TASA_SESION: u32 = 0x08;
const TASA_CAPA: u32 = 0x09;
const TASA_CUADRO: u32 = 0x0a;
const CABECERA_REBANADA: u32 = 0x0b;
const CUADRO: u32 = 0x0c;
const CALIDAD: u32 = 0x0d;
const DESBLOQUEO: u32 = 0x0e;
const REFRESCO: u32 = 0x0f;
const CONTEXTO: u32 = 0x10;
const FLUJO: u32 = 0x11;
const REPORTE: u32 = 0x12;
const UNIDAD: u32 = 0x13;

const ABRIR: u32 = 0x0800_0001;
const CERRAR: u32 = 0x0800_0002;
const CODIFICAR: u32 = 0x0800_0003;
const ARRANCAR_TASA: u32 = 0x0800_0004;
const ARRANCAR_VBV: u32 = 0x0800_0005;
const RAPIDO: u32 = 0x0800_0006;

const INTERFAZ: u32 = 0x0001_0001;
/// Tipos de las unidades que se insertan.
const UNIDAD_AUD: u32 = 1;
const UNIDAD_VPS: u32 = 2;
const UNIDAD_SPS: u32 = 3;
const UNIDAD_PPS: u32 = 4;
/// Instrucciones de la plantilla de la rebanada.
const FIN: u32 = 0;
const FIN_DEPENDIENTE: u32 = 1;
const COPIAR: u32 = 2;
const PRIMERA: u32 = 3;
const SEGMENTO: u32 = 4;
const DELTA_QP: u32 = 5;

const NAL_IDR: u32 = 19;
const NAL_TRAIL_R: u32 = 1;
/// Bits de la cuenta de orden de imagen.
const BITS_ORDEN: u32 = 8;
const LARGO_DE_SESION: u64 = 128 * 1024;

/// El nivel más bajo (por 30) para el tamaño a 30 cuadros por segundo.
fn nivel(muestras: u64) -> Option<u32> {
    const NIVELES: [(u32, u64, u64); 9] = [
        (30, 36_864, 552_960),
        (60, 122_880, 3_686_400),
        (63, 245_760, 7_372_800),
        (90, 552_960, 16_588_800),
        (93, 983_040, 33_177_600),
        (120, 2_228_224, 66_846_720),
        (123, 2_228_224, 133_693_440),
        (150, 8_912_896, 267_386_880),
        (153, 8_912_896, 534_773_760),
    ];
    let por_segundo = muestras * u64::from(CUADROS_POR_SEGUNDO);
    NIVELES.iter().find(|n| muestras <= n.1 && por_segundo <= n.2).map(|n| n.0)
}

/// El perfil, escalón y nivel, iguales en VPS y SPS.
fn perfil_y_nivel(e: &mut Escritor, nivel: u32) {
    e.bits(2, 0);
    e.bit(0);
    e.bits(5, 1);
    e.bits(32, 0x6000_0000);
    e.bits(32, 0xb000_0000);
    e.bits(16, 0);
    e.bits(8, nivel);
}

fn vps(nivel: u32) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.bits(4, 0);
    e.bits(2, 3);
    e.bits(6, 0);
    e.bits(3, 0);
    e.bit(1);
    e.bits(16, 0xffff);
    perfil_y_nivel(&mut e, nivel);
    // Un solo juego de límites de capa: un cuadro guardado y sin reordenar.
    e.bit(0);
    e.ue(1);
    e.ue(0);
    e.ue(0);
    e.bits(6, 0);
    e.ue(0);
    e.bit(0);
    e.bit(0);
    e.cerrar();
    e.como_nal(&[0x40, 0x01])
}

fn sps(nivel: u32, ancho: u32, alto: u32, codificado: (u32, u32)) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.bits(4, 0);
    e.bits(3, 0);
    e.bit(1);
    perfil_y_nivel(&mut e, nivel);
    e.ue(0);
    // 4:2:0 y el tamaño codificado, recortado al pedido.
    e.ue(1);
    e.ue(codificado.0);
    e.ue(codificado.1);
    let derecha = codificado.0.saturating_sub(ancho) / 2;
    let abajo = codificado.1.saturating_sub(alto) / 2;
    e.si(derecha != 0 || abajo != 0);
    if derecha != 0 || abajo != 0 {
        e.ue(0);
        e.ue(derecha);
        e.ue(0);
        e.ue(abajo);
    }
    e.ue(0);
    e.ue(0);
    e.ue(BITS_ORDEN - 4);
    e.bit(0);
    e.ue(1);
    e.ue(0);
    e.ue(0);
    // Bloques de 8 a 64 y transformadas de 4 a 32.
    e.ue(0);
    e.ue(3);
    e.ue(0);
    e.ue(3);
    e.ue(3);
    e.ue(3);
    // Sin listas de escalado; con particiones asimétricas; sin SAO ni PCM.
    e.bit(0);
    e.bit(1);
    e.bit(0);
    e.bit(0);
    // Un conjunto de referencias: el cuadro anterior.
    e.ue(1);
    e.ue(1);
    e.ue(0);
    e.ue(0);
    e.bit(1);
    // Sin largo plazo, vectores temporales, suavizado fuerte, VUI ni extensiones.
    e.bit(0);
    e.bit(0);
    e.bit(0);
    e.bit(0);
    e.bit(0);
    e.cerrar();
    e.como_nal(&[0x42, 0x01])
}

fn pps(con_tasa: bool) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.ue(0);
    e.ue(0);
    // Rebanadas dependientes, sin bandera de salida ni bits extra ni signos
    // ocultos; con `cabac_init` por rebanada.
    e.bit(1);
    e.bit(0);
    e.bits(3, 0);
    e.bit(0);
    e.bit(1);
    e.ue(0);
    e.ue(0);
    e.se(0);
    e.bit(0);
    e.bit(0);
    // Con control de tasa el cuantizador cambia por bloque.
    e.si(con_tasa);
    if con_tasa {
        e.ue(0);
    }
    e.se(0);
    e.se(0);
    // Sin desfases de croma por rebanada, predicción ponderada, salto de
    // cuantización, baldosas ni ondas.
    e.bits(6, 0);
    // Filtro entre rebanadas y control de desbloqueo (activo, sin desfases).
    e.bit(1);
    e.bit(1);
    e.bit(0);
    e.bit(0);
    e.se(0);
    e.se(0);
    e.bit(0);
    e.bit(0);
    e.ue(0);
    e.bits(2, 0);
    e.cerrar();
    e.como_nal(&[0x44, 0x01])
}

fn aud(idr: bool) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    e.bits(3, u32::from(!idr));
    e.cerrar();
    e.como_nal(&[0x46, 0x01])
}

/// La unidad como bloque de la tanda: tipo, bytes y las palabras, la primera
/// letra arriba.
fn unidad(t: &mut Tanda, tipo: u32, nal: &[u8]) {
    let mut cuerpo = alloc::vec![tipo, nal.len() as u32];
    cuerpo.extend(nal.chunks(4).map(palabra_grande));
    t.bloque(UNIDAD, &cuerpo);
}

fn palabra_grande(b: &[u8]) -> u32 {
    (0..4).fold(0u32, |v, i| v << 8 | u32::from(b.get(i).copied().unwrap_or(0)))
}

/// La plantilla de la cabecera de rebanada: trozos de bits fijos (una palabra
/// cada uno) intercalados con lo que rellena el firmware.
fn plantilla(idr: bool, orden: u32) -> Vec<u32> {
    let mut trozos: Vec<u32> = Vec::new();
    let mut ordenes: Vec<[u32; 2]> = Vec::new();
    let mut copiar = |e: Escritor, bits: u32, ordenes: &mut Vec<[u32; 2]>| {
        trozos.push(palabra_grande(&e.bytes()));
        ordenes.push([COPIAR, bits]);
    };
    let nal = if idr { NAL_IDR } else { NAL_TRAIL_R };

    let mut e = Escritor::nuevo();
    e.bit(0);
    e.bits(6, nal);
    e.bits(6, 0);
    e.bits(3, 1);
    copiar(e, 16, &mut ordenes);
    ordenes.push([PRIMERA, 0]);

    let mut e = Escritor::nuevo();
    let bits = if idr {
        e.bit(0);
        e.ue(0);
        2
    } else {
        e.ue(0);
        1
    };
    copiar(e, bits, &mut ordenes);
    ordenes.push([SEGMENTO, 0]);
    ordenes.push([FIN_DEPENDIENTE, 0]);

    let mut e = Escritor::nuevo();
    let bits = if idr {
        // Rebanada I.
        e.ue(2);
        3
    } else {
        e.ue(1);
        e.bits(BITS_ORDEN, orden);
        // El conjunto de la SPS, sin cambiar el número de referencias,
        // `cabac_init` a cero y cinco candidatos.
        e.bit(1);
        e.bit(0);
        e.bit(0);
        e.ue(0);
        3 + BITS_ORDEN + 1 + 1 + 1 + 1
    };
    copiar(e, bits, &mut ordenes);
    ordenes.push([DELTA_QP, 0]);

    let mut e = Escritor::nuevo();
    e.bit(1);
    copiar(e, 1, &mut ordenes);
    ordenes.push([FIN, 0]);

    trozos.resize(16, 0);
    ordenes.resize(16, [FIN, 0]);
    trozos.extend(ordenes.into_iter().flatten());
    trozos
}

pub struct CodificadorH265 {
    pub ancho: u32,
    pub alto: u32,
    nivel: u32,
    control: Control,
    informacion: Zona,
    reporte: Zona,
    bits: Zona,
    referencias: Option<Zona>,
    paso: Option<u32>,
    tarea: u32,
    /// Cuadros desde el último clave.
    numero: Option<u32>,
}

impl CodificadorH265 {
    pub fn abrir(gmc: &mut Gmc, ancho: u32, alto: u32, tasa: Option<Tasa>) -> Result<CodificadorH265, Fallo> {
        if ancho < 128 || alto < 128 || ancho % 2 != 0 || alto % 2 != 0 {
            return Err(Fallo::no_soportado(&format!("UVD no codifica {ancho}×{alto}: al menos 128×128 y pares")));
        }
        let nivel = nivel(u64::from(ancho) * u64::from(alto))
            .ok_or_else(|| Fallo::no_soportado("ese tamaño pasa de los niveles de H.265"))?;
        let comprimido = (u64::from(ancho) * u64::from(alto) * 3 / 2).max(1 << 20).next_multiple_of(4096);
        let informacion = Zona::nueva(gmc, LARGO_DE_SESION, 4096)?;
        let reporte = Zona::nueva(gmc, 4096, 4096)?;
        let bits = Zona::nueva(gmc, comprimido, 4096)?;
        Ok(CodificadorH265 {
            ancho,
            alto,
            nivel,
            control: Control::de(tasa),
            informacion,
            reporte,
            bits,
            referencias: None,
            paso: None,
            tarea: 0,
            numero: None,
        })
    }

    pub fn perder(&mut self) {
        self.paso = None;
        self.numero = None;
    }

    /// Abre una tanda: la información de la sesión y la tarea, cuyo largo
    /// (la primera palabra tras la orden) se pone al cerrar.
    fn empezar(&mut self, con_reporte: bool) -> (Tanda, usize) {
        let mut t = Tanda::default();
        let [alta, baja] = direccion(self.informacion.direccion());
        t.bloque(INFORMACION, &[0, INTERFAZ, alta, baja]);
        let en = t.0.len();
        self.tarea = self.tarea.wrapping_add(1);
        t.bloque(TAREA, &[0, self.tarea, u32::from(con_reporte)]);
        (t, en)
    }

    fn cerrar_tanda(t: &mut Tanda, en: usize) {
        let largo = (t.0.len() - en) as u32 * 4;
        if let Some(p) = t.0.get_mut(en + 2) {
            *p = largo;
        }
    }

    fn crear(&mut self, gmc: &mut Gmc, uvd: &mut Uvd, paso: u32) -> Result<(), Fallo> {
        if self.paso.is_some() {
            self.destruir(gmc, uvd)?;
        }
        self.numero = None;
        if let Some(z) = self.referencias.take() {
            z.soltar(gmc)?;
        }
        let filas = u64::from(self.alto).next_multiple_of(32);
        let bytes = (u64::from(paso) * filas * 3).next_multiple_of(4096);
        self.referencias = Some(Zona::nueva(gmc, bytes, 4096)?);
        self.informacion.borrar(gmc, 0, LARGO_DE_SESION)?;

        let c = &self.control;
        let metodo = match c.metodo {
            3 => 3,
            4 => 2,
            _ => 0,
        };
        let (ancho64, alto16) = (self.ancho.next_multiple_of(64), self.alto.next_multiple_of(16));
        let ctbs = self.ancho.div_ceil(64) * self.alto.div_ceil(64);
        let (mut t, en) = self.empezar(false);
        let c = &self.control;
        t.bloque(ABRIR, &[]);
        t.bloque(SESION, &[ancho64, alto16, ancho64 - self.ancho, alto16 - self.alto, 0, 0]);
        t.bloque(REBANADAS, &[0, ctbs, ctbs]);
        t.bloque(DETALLES, &[0, 0, 0, 0, 0, 1, 1]);
        t.bloque(DESBLOQUEO, &[1, 0, 0, 0, 0, 0]);
        t.bloque(CAPAS, &[1, 1]);
        t.bloque(TASA_SESION, &[metodo, 48]);
        t.bloque(CALIDAD, &[0, 0, 0]);
        t.bloque(CAPA, &[0]);
        t.bloque(
            TASA_CAPA,
            &[
                c.objetivo,
                c.pico,
                CUADROS_POR_SEGUNDO,
                1,
                c.bufer,
                c.objetivo / CUADROS_POR_SEGUNDO,
                c.pico / CUADROS_POR_SEGUNDO,
                0,
            ],
        );
        t.bloque(CAPA, &[0]);
        t.bloque(TASA_CUADRO, &[c.cuantizador, 0, 51, 0, 0, 0, u32::from(metodo != 0)]);
        t.bloque(ARRANCAR_TASA, &[]);
        t.bloque(ARRANCAR_VBV, &[]);
        Self::cerrar_tanda(&mut t, en);
        uvd.entregar_codificacion(gmc, &t.0)?;
        self.paso = Some(paso);
        Ok(())
    }

    pub fn codificar(&mut self, gmc: &mut Gmc, uvd: &mut Uvd, origen: &Origen, clave: bool) -> Result<Codificado, Fallo> {
        if self.paso != Some(origen.paso) {
            self.crear(gmc, uvd, origen.paso)?;
        }
        let resultado = self.cuadro(gmc, uvd, origen, clave);
        if resultado.is_err() {
            self.numero = None;
        }
        resultado
    }

    fn cuadro(&mut self, gmc: &mut Gmc, uvd: &mut Uvd, origen: &Origen, clave: bool) -> Result<Codificado, Fallo> {
        let numero = match self.numero {
            Some(n) if !clave => n.wrapping_add(1),
            _ => 0,
        };
        let idr = numero == 0;
        let referencias =
            self.referencias.as_ref().ok_or_else(|| Fallo::protocolo("UVD sin memoria de referencias"))?.direccion();
        let paso = origen.paso;
        let filas = self.alto.next_multiple_of(16);
        let codificado = (self.ancho.next_multiple_of(64), filas);
        let con_tasa = self.control.metodo != 0;

        let (mut t, en) = self.empezar(true);
        unidad(&mut t, UNIDAD_AUD, &aud(idr));
        if idr {
            unidad(&mut t, UNIDAD_VPS, &vps(self.nivel));
            unidad(&mut t, UNIDAD_SPS, &sps(self.nivel, self.ancho, self.alto, codificado));
            unidad(&mut t, UNIDAD_PPS, &pps(con_tasa));
        }
        t.bloque(CABECERA_REBANADA, &plantilla(idr, numero));
        let [la, lb] = direccion(origen.luma);
        let [ca, cb] = direccion(origen.croma);
        // Dos imágenes reconstruidas, que se alternan.
        let anterior = if idr { 0xffff_ffff } else { numero.wrapping_sub(1) % 2 };
        let tipo = if idr { 2 } else { 1 };
        t.bloque(
            CUADRO,
            &[tipo, self.bits.largo() as u32, la, lb, ca, cb, paso, paso, 0, 0, anterior, numero % 2],
        );
        let [alta, baja] = direccion(referencias);
        let imagen = paso * filas;
        let mut contexto = alloc::vec![alta, baja, 0, 0, paso, paso, 2, 0, imagen, imagen * 3 / 2, imagen * 5 / 2];
        // El resto de la tabla (hasta 34 imágenes y la precodificación), vacío.
        contexto.resize(contexto.len() + 136, 0);
        t.bloque(CONTEXTO, &contexto);
        let [alta, baja] = direccion(self.bits.direccion());
        t.bloque(FLUJO, &[0, alta, baja, self.bits.largo() as u32, 0]);
        let [alta, baja] = direccion(self.reporte.direccion());
        t.bloque(REPORTE, &[0, alta, baja, 16, 40]);
        t.bloque(REFRESCO, &[0, 0, 0]);
        t.bloque(RAPIDO, &[]);
        t.bloque(CODIFICAR, &[]);
        Self::cerrar_tanda(&mut t, en);

        self.reporte.borrar(gmc, 0, 64)?;
        gmc.vaciar_hdp();
        uvd.entregar_codificacion(gmc, &t.0)?;

        let palabra = |n: u64| self.reporte.leer32(gmc, n * 4);
        let (estado, bytes) = (palabra(3), palabra(6));
        if estado != 0 || bytes == 0 || u64::from(bytes) > self.bits.largo() {
            return Err(Fallo::nuevo(
                Causa::Protocolo,
                format!("UVD no entregó el cuadro (estado {estado:#x}, {bytes} bytes)"),
            ));
        }
        let mut datos = alloc::vec![0u8; bytes as usize];
        self.bits.leer(gmc, 0, &mut datos)?;
        self.numero = Some(numero);
        Ok(Codificado { datos, clave: idr })
    }

    fn destruir(&mut self, gmc: &mut Gmc, uvd: &mut Uvd) -> Result<(), Fallo> {
        let (mut t, en) = self.empezar(false);
        t.bloque(CERRAR, &[]);
        Self::cerrar_tanda(&mut t, en);
        self.paso = None;
        uvd.entregar_codificacion(gmc, &t.0)
    }

    pub fn cerrar(mut self, gmc: &mut Gmc, uvd: Option<&mut Uvd>) -> Result<(), Fallo> {
        let mut resultado = Ok(());
        if let Some(uvd) = uvd {
            if uvd.en_marcha() && self.paso.is_some() {
                resultado = self.destruir(gmc, uvd);
            }
        }
        for zona in [Some(self.informacion), Some(self.reporte), Some(self.bits), self.referencias].into_iter().flatten() {
            let soltada = zona.soltar(gmc);
            resultado = resultado.and(soltada);
        }
        resultado
    }
}
