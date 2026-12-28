//! Una sesión de codificación H.264 en VCE, perfil base: cuadros I y P con una
//! referencia, con cuantizador fijo o tasa constante o variable a 30 cuadros
//! por segundo (el pedido no dice otra). El firmware escribe las cabeceras SPS
//! y PPS delante de cada cuadro clave.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::{Codificado, Tasa};
use controlador::{Causa, Fallo};

use super::memoria::Zona;
use super::vce::{Dialecto, Vce};
use crate::memoria::Gmc;

const SESION: u32 = 0x0000_0001;
const TAREA: u32 = 0x0000_0002;
const CREAR: u32 = 0x0100_0001;
const DESTRUIR: u32 = 0x0200_0001;
const CODIFICAR: u32 = 0x0300_0001;
const EXTENSION: u32 = 0x0400_0001;
const CUADROS: u32 = 0x0400_0002;
const TASA: u32 = 0x0400_0005;
const MOVIMIENTO: u32 = 0x0400_0007;
const DECISION: u32 = 0x0400_0008;
const VUI: u32 = 0x0400_0009;
const CONTEXTO: u32 = 0x0500_0001;
const AUXILIAR: u32 = 0x0500_0002;
const FLUJO: u32 = 0x0500_0004;
const REPORTE: u32 = 0x0500_0005;

/// Operaciones de la tarea.
const OP_CREAR: u32 = 0;
const OP_DESTRUIR: u32 = 1;
const OP_CONFIGURAR: u32 = 2;
const OP_CODIFICAR: u32 = 3;

const PERFIL_BASE: u32 = 66;
const CUADRO_P: u32 = 0;
const CUADRO_IDR: u32 = 3;
pub(super) const CUADROS_POR_SEGUNDO: u32 = 30;
const LARGO_REPORTE: u64 = 512;
/// Cada uno de los ocho búferes auxiliares de los dos conductos.
const LARGO_AUXILIAR: u64 = 163_840;

/// El nivel más bajo que admite el tamaño a 30 cuadros por segundo.
fn nivel(macrobloques: u64) -> Option<u32> {
    const NIVELES: [(u32, u64, u64); 8] = [
        (30, 1_620, 40_500),
        (31, 3_600, 108_000),
        (32, 5_120, 216_000),
        (40, 8_192, 245_760),
        (42, 8_704, 522_240),
        (50, 22_080, 589_824),
        (51, 36_864, 983_040),
        (52, 36_864, 2_073_600),
    ];
    let por_segundo = macrobloques * u64::from(CUADROS_POR_SEGUNDO);
    NIVELES.iter().find(|n| macrobloques <= n.1 && por_segundo <= n.2).map(|n| n.0)
}

/// Macrobloques que caben en la memoria de referencias de cada nivel.
fn cupo_del_nivel(nivel: u32) -> u64 {
    match nivel {
        30 => 8_100,
        31 => 18_000,
        32 => 20_480,
        40 => 32_768,
        42 => 34_816,
        50 => 110_400,
        _ => 184_320,
    }
}

/// Los números del control de tasa.
pub(super) struct Control {
    /// Como lo numera VCE: 0 ninguno, 3 constante, 4 variable.
    pub metodo: u32,
    pub objetivo: u32,
    pub pico: u32,
    pub cuantizador: u32,
    pub bufer: u32,
}

impl Control {
    pub fn de(tasa: Option<Tasa>) -> Control {
        let fijo = |q: u32| Control { metodo: 0, objetivo: 0, pico: 0, cuantizador: q, bufer: 20_000_000 };
        match tasa {
            None => fijo(26),
            Some(Tasa::Fija { cuantizador }) => fijo(u32::from(cuantizador.min(51))),
            Some(Tasa::Constante { bits_por_segundo }) => Control {
                metodo: 3,
                objetivo: bits_por_segundo,
                pico: bits_por_segundo,
                cuantizador: 26,
                bufer: bits_por_segundo,
            },
            Some(Tasa::Variable { bits_por_segundo, maximo }) => Control {
                metodo: 4,
                objetivo: bits_por_segundo,
                pico: maximo.max(bits_por_segundo),
                cuantizador: 26,
                bufer: if bits_por_segundo < 2_000_000 {
                    (bits_por_segundo / 4).saturating_mul(11).min(2_000_000)
                } else {
                    bits_por_segundo
                },
            },
        }
    }
}

/// Una tanda de órdenes: cada bloque lleva delante su largo en bytes y su orden.
#[derive(Default)]
pub(super) struct Tanda(pub Vec<u32>);

impl Tanda {
    pub fn bloque(&mut self, orden: u32, cuerpo: &[u32]) {
        self.0.push((cuerpo.len() as u32 + 2) * 4);
        self.0.push(orden);
        self.0.extend_from_slice(cuerpo);
    }

    fn tarea(&mut self, operacion: u32, reporte: u32) {
        self.bloque(TAREA, &[0xffff_ffff, operacion, 0, 0, reporte, 0]);
    }
}

/// Las dos palabras de una dirección, la alta primero.
pub(super) fn direccion(d: u64) -> [u32; 2] {
    [(d >> 32) as u32, d as u32]
}

/// El cuadro de origen, ya comprobado contra la sesión.
pub struct Origen {
    pub luma: u64,
    pub croma: u64,
    pub paso: u32,
}

/// El último cuadro reconstruido.
#[derive(Clone, Copy)]
struct Anterior {
    tipo: u32,
    numero: u32,
    orden: u32,
}

pub struct Codificador {
    flujo: u32,
    pub ancho: u32,
    pub alto: u32,
    nivel: u32,
    control: Control,
    reporte: Zona,
    bits: Zona,
    referencias: Option<Zona>,
    /// Las ranuras de la memoria de referencias: la primera tiene el cuadro
    /// anterior y en la última se escribe el nuevo.
    ranuras: Vec<u32>,
    anterior: Option<Anterior>,
    /// El paso de la imagen con que se creó; el firmware lo recuerda.
    paso: Option<u32>,
    cuadros: u32,
}

impl Codificador {
    pub fn abrir(
        gmc: &mut Gmc,
        flujo: u32,
        ancho: u32,
        alto: u32,
        tasa: Option<Tasa>,
    ) -> Result<Codificador, Fallo> {
        if ancho < 128 || alto < 96 || ancho % 2 != 0 || alto % 2 != 0 {
            return Err(Fallo::no_soportado(&format!("VCE no codifica {ancho}×{alto}: al menos 128×96 y pares")));
        }
        let macrobloques = u64::from(ancho.div_ceil(16)) * u64::from(alto.div_ceil(16));
        let nivel = nivel(macrobloques).ok_or_else(|| Fallo::no_soportado("ese tamaño pasa de los niveles de H.264"))?;
        let comprimido = (u64::from(ancho) * u64::from(alto) * 3 / 2).max(1 << 20).next_multiple_of(4096);
        let reporte = Zona::nueva(gmc, 4096, 4096)?;
        let bits = match Zona::nueva(gmc, comprimido, 4096) {
            Ok(z) => z,
            Err(f) => {
                reporte.soltar(gmc)?;
                return Err(f);
            }
        };
        Ok(Codificador {
            flujo,
            ancho,
            alto,
            nivel,
            control: Control::de(tasa),
            reporte,
            bits,
            referencias: None,
            ranuras: Vec::new(),
            anterior: None,
            paso: None,
            cuadros: 0,
        })
    }

    /// El motor se reinició: la sesión ya no existe en el firmware.
    pub fn perder(&mut self) {
        self.paso = None;
        self.anterior = None;
    }

    pub fn codificar(&mut self, gmc: &mut Gmc, vce: &mut Vce, origen: &Origen, clave: bool) -> Result<Codificado, Fallo> {
        if self.paso != Some(origen.paso) {
            self.crear(gmc, vce, origen.paso)?;
        }
        let resultado = self.cuadro(gmc, vce, origen, clave);
        if resultado.is_err() {
            // No se sabe qué quedó reconstruido: el siguiente es clave.
            self.anterior = None;
        }
        resultado
    }

    fn medidas(&self) -> (u64, u64) {
        let paso = u64::from(self.paso.unwrap_or(0)).next_multiple_of(128);
        (paso, u64::from(self.alto).next_multiple_of(16))
    }

    fn crear(&mut self, gmc: &mut Gmc, vce: &mut Vce, paso: u32) -> Result<(), Fallo> {
        if self.paso.is_some() {
            self.destruir(gmc, vce)?;
        }
        self.paso = None;
        self.anterior = None;
        self.cuadros = 0;
        if let Some(z) = self.referencias.take() {
            z.soltar(gmc)?;
        }
        let macrobloques = u64::from(self.ancho.div_ceil(16)) * u64::from(self.alto.div_ceil(16));
        let cuantas = (cupo_del_nivel(self.nivel) / macrobloques.max(1)).clamp(2, 16);
        let filas = u64::from(self.alto).next_multiple_of(32);
        let mut bytes = u64::from(paso).next_multiple_of(128) * filas * 3 / 2 * cuantas;
        if vce.doble_conducto() {
            bytes += 8 * LARGO_AUXILIAR;
        }
        self.referencias = Some(Zona::nueva(gmc, bytes.next_multiple_of(4096), 4096)?);
        self.ranuras = (0..cuantas as u32).collect();

        let alto16 = self.alto.next_multiple_of(16);
        let mut t = Tanda::default();
        t.bloque(SESION, &[self.flujo]);
        t.tarea(OP_CREAR, 0);
        let mut crear = alloc::vec![0, PERFIL_BASE, self.nivel, 0, self.ancho, self.alto, paso, paso, alto16 / 8];
        match vce.dialecto() {
            Dialecto::V50 => crear.push(0),
            // Una sola instancia por cuadro, sin codificación previa.
            Dialecto::V52 => crear.extend_from_slice(&[0x0100_0201, 0, 0, 0, 0]),
        }
        t.bloque(CREAR, &crear);
        self.configurar(&mut t);
        self.pedir_reporte(&mut t);
        self.reporte.borrar(gmc, 0, LARGO_REPORTE)?;
        vce.entregar(gmc, &t.0)?;
        self.paso = Some(paso);
        Ok(())
    }

    fn pedir_reporte(&self, t: &mut Tanda) {
        let [alta, baja] = direccion(self.reporte.direccion());
        t.bloque(REPORTE, &[alta, baja, 1]);
    }

    fn configurar(&self, t: &mut Tanda) {
        let c = &self.control;
        t.tarea(OP_CONFIGURAR, 0xffff_ffff);
        t.bloque(
            TASA,
            &[
                c.metodo,
                c.objetivo,
                c.pico,
                CUADROS_POR_SEGUNDO,
                0,
                c.cuantizador,
                c.cuantizador,
                c.cuantizador,
                c.bufer,
                1,
                0,
                0,
                0,
                c.objetivo / CUADROS_POR_SEGUNDO,
                c.pico / CUADROS_POR_SEGUNDO,
                0,
                0,
                51,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
            ],
        );
        t.bloque(EXTENSION, &[3]);
        // Búsqueda de movimiento: diezmada, a medio píxel, en ±16.
        t.bloque(MOVIMIENTO, &[1, 1, 0, 0, 0, 0, 16, 16, 16, 16, 0, 0, 0, 0xfe, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0]);
        t.bloque(DECISION, &[0; 17]);
        let mut vui = alloc::vec![0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 2, 2, 2, 0, 0, 0];
        // Cadencia fija, sin HRD.
        vui.extend_from_slice(&[1, 1, CUADROS_POR_SEGUNDO * 2, 1, 0, 0, 4, 6]);
        vui.resize(vui.len() + 32 * 3, 0);
        vui.extend_from_slice(&[0x17, 0x17, 0x17, 0x18, 0, 0, 0, 1, 2, 1, 16, 16, 3, 3]);
        t.bloque(VUI, &vui);
        let macrobloques = self.ancho.div_ceil(16) * self.alto.div_ceil(16);
        let derecha = (self.ancho.next_multiple_of(16) - self.ancho) >> 1;
        let abajo = (self.alto.next_multiple_of(16) - self.alto) >> 1;
        t.bloque(
            CUADROS,
            &[
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                derecha,
                0,
                abajo,
                macrobloques,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0x40,
                0,
                0,
                1,
                2,
                1,
                1,
                0,
                0,
            ],
        );
    }

    /// Dónde están la luma y el croma de una ranura.
    fn ranura(&self, n: u32) -> [u32; 2] {
        let (paso, filas) = self.medidas();
        let luma = u64::from(n) * (paso * filas * 3 / 2);
        [luma as u32, (luma + paso * filas) as u32]
    }

    fn cuadro(&mut self, gmc: &mut Gmc, vce: &mut Vce, origen: &Origen, clave: bool) -> Result<Codificado, Fallo> {
        let idr = clave || self.anterior.is_none();
        if idr {
            self.ranuras.sort_unstable();
        }
        let numero = if idr { 0 } else { self.anterior.map_or(0, |a| a.numero.wrapping_add(1)) };
        let orden = numero.wrapping_mul(2);
        let tipo = if idr { CUADRO_IDR } else { CUADRO_P };
        let contexto = self.referencias.as_ref().ok_or_else(|| Fallo::protocolo("VCE sin memoria de referencias"))?;
        let (inicio, largo) = (contexto.direccion(), contexto.largo());
        let actual = self.ranuras.last().copied().unwrap_or(0);

        let mut t = Tanda::default();
        t.bloque(SESION, &[self.flujo]);
        t.tarea(OP_CODIFICAR, 0);
        t.bloque(CONTEXTO, &direccion(inicio));
        let [alta, baja] = direccion(self.bits.direccion());
        t.bloque(FLUJO, &[alta, baja, self.bits.largo() as u32]);
        if vce.doble_conducto() {
            let primero = largo - 8 * LARGO_AUXILIAR;
            let mut aux = [0u32; 16];
            for (i, v) in aux.iter_mut().enumerate() {
                *v = if i < 8 { (primero + i as u64 * LARGO_AUXILIAR) as u32 } else { LARGO_AUXILIAR as u32 };
            }
            t.bloque(AUXILIAR, &aux);
        }
        let [la, lb] = direccion(origen.luma);
        let [ca, cb] = direccion(origen.croma);
        let mut c = alloc::vec![
            if idr { 0x11 } else { 0 },
            0,
            self.bits.largo() as u32,
            0,
            0,
            0,
            0,
            la,
            lb,
            ca,
            cb,
            self.alto.next_multiple_of(16),
            origen.paso,
            origen.paso,
            if vce.doble_conducto() { 0 } else { 0x0001_0000 },
            0,
            tipo,
            u32::from(idr),
            0,
            0,
            1,
            0,
            0,
            0,
            0,
        ];
        // Sin reordenar listas ni marcar cuadros.
        c.resize(c.len() + 4 * 2 + 4 * 5, 0);
        // Las referencias: la anterior en la lista 0, nada más.
        c.push(0);
        match self.anterior.filter(|_| !idr) {
            Some(a) => {
                let [luma, croma] = self.ranura(self.ranuras.first().copied().unwrap_or(0));
                c.extend_from_slice(&[a.tipo, a.numero, a.orden, luma, croma]);
            }
            None => c.extend_from_slice(&[0, 0, 0, 0xffff_ffff, 0xffff_ffff]),
        }
        for _ in 0..2 {
            c.extend_from_slice(&[0, 0, 0, 0, 0xffff_ffff, 0xffff_ffff]);
        }
        let [luma, croma] = self.ranura(actual);
        c.extend_from_slice(&[luma, croma, 0, 0, 0, 0, 0]);
        let cuantos = match vce.dialecto() {
            Dialecto::V50 => 0,
            Dialecto::V52 => self.cuadros,
        };
        c.extend_from_slice(&[cuantos, numero, orden, 0, 0, 0, 0, 0]);
        if vce.dialecto() == Dialecto::V52 {
            // Sin cuantización adaptativa.
            c.resize(c.len() + 10, 0);
        }
        t.bloque(CODIFICAR, &c);
        self.pedir_reporte(&mut t);

        self.reporte.borrar(gmc, 0, LARGO_REPORTE)?;
        gmc.vaciar_hdp();
        vce.entregar(gmc, &t.0)?;

        let palabra = |n: u64| self.reporte.leer32(gmc, n * 4);
        let bytes = if palabra(1) != 0 { palabra(4).wrapping_sub(palabra(9)) } else { 0 };
        if bytes == 0 || u64::from(bytes) > self.bits.largo() {
            return Err(Fallo::nuevo(
                Causa::Protocolo,
                format!("VCE no entregó el cuadro (reporte {}, {}, {})", palabra(1), palabra(4), palabra(9)),
            ));
        }
        let mut datos = alloc::vec![0u8; bytes as usize];
        self.bits.leer(gmc, 0, &mut datos)?;

        // La ranura escrita pasa al frente.
        if let Some(n) = self.ranuras.pop() {
            self.ranuras.insert(0, n);
        }
        self.anterior = Some(Anterior { tipo, numero, orden });
        self.cuadros = self.cuadros.wrapping_add(1);
        Ok(Codificado { datos, clave: idr })
    }

    fn destruir(&mut self, gmc: &mut Gmc, vce: &mut Vce) -> Result<(), Fallo> {
        let mut t = Tanda::default();
        t.bloque(SESION, &[self.flujo]);
        t.tarea(OP_DESTRUIR, 0);
        self.pedir_reporte(&mut t);
        t.bloque(DESTRUIR, &[]);
        self.paso = None;
        self.reporte.borrar(gmc, 0, LARGO_REPORTE)?;
        vce.entregar(gmc, &t.0)
    }

    /// Cierra la sesión en el firmware (si sigue en marcha) y suelta la memoria.
    pub fn cerrar(mut self, gmc: &mut Gmc, vce: Option<&mut Vce>) -> Result<(), Fallo> {
        let mut resultado = Ok(());
        if let Some(vce) = vce {
            if vce.en_marcha() && self.paso.is_some() {
                resultado = self.destruir(gmc, vce);
            }
        }
        for zona in [Some(self.reporte), Some(self.bits), self.referencias].into_iter().flatten() {
            let soltada = zona.soltar(gmc);
            resultado = resultado.and(soltada);
        }
        resultado
    }
}
