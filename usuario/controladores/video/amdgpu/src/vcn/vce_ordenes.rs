//! Una sesión de codificación H.264 del VCE: sus búferes y sus paquetes. Cada
//! paquete es su largo en bytes, su número y sus datos. El motor escribe la
//! rebanada; SPS y PPS los antepone este módulo a los cuadros clave.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::Codificado;
use video_flujo::escritura::{self, Forma};

use super::codificacion::{CUANTIZADOR, Control};
use super::codificador::{ALTO_MAXIMO, ANCHO_MAXIMO, ORDENES, Origen, Pedido, Sesion, nivel};
use crate::base::memoria::{BuferVideo, Memorias};
use crate::gpu::registros::{invalidar_hdp, limpiar, sacar32};
use crate::interfaz::{Bufer, Falla, R, Registros};

// Paquetes.
const SESION: u32 = 0x1;
const TAREA: u32 = 0x2;
const CREAR: u32 = 0x0100_0001;
const DESTRUIR: u32 = 0x0200_0001;
const CUADRO: u32 = 0x0300_0001;
const EXTENSION: u32 = 0x0400_0001;
const CONTROL_DE_IMAGEN: u32 = 0x0400_0002;
const TASA: u32 = 0x0400_0005;
const MOVIMIENTO: u32 = 0x0400_0007;
const RDO: u32 = 0x0400_0008;
const CONTEXTO: u32 = 0x0500_0001;
const AUXILIAR: u32 = 0x0500_0002;
const FLUJO: u32 = 0x0500_0004;
const RETORNO: u32 = 0x0500_0005;

// Operaciones de una tarea.
const ABRIR: u32 = 0;
const CERRAR: u32 = 1;
const CODIFICAR: u32 = 3;

// Tipos de imagen y de control de la tasa.
const TIPO_P: u32 = 0;
const TIPO_IDR: u32 = 3;
const TASA_FIJA: u32 = 0;
const TASA_CONSTANTE: u32 = 3;
const TASA_VARIABLE: u32 = 4;

const PERFIL_MAIN: u32 = 77;
/// El firmware escribe `frame_num` con estos bits.
const BITS_DE_CUADRO: u32 = 7;
const CUADROS_POR_SEGUNDO: u32 = 30;
/// Cada cuántos cuadros reparte la tasa.
const GRUPO: u32 = 300;
const SIN_REFERENCIA: u32 = 0xffff_ffff;
/// Con dos tuberías, lo que va delante de las imágenes reconstruidas: ocho
/// filas de salida de 160 KiB.
const FILA_AUXILIAR: u32 = 4096 * 16 * 5 / 2;
const FILAS_AUXILIARES: u32 = 8;
const RESPUESTA: usize = 4096;

struct Paquetes(Vec<u32>);

impl Paquetes {
    fn poner(&mut self, numero: u32, datos: &[u32]) {
        self.0.push((datos.len() as u32 + 2) * 4);
        self.0.push(numero);
        self.0.extend_from_slice(datos);
    }
}

fn mitades(direccion: u64) -> [u32; 2] {
    [(direccion >> 32) as u32, direccion as u32]
}

pub struct Codificador {
    cliente: u32,
    /// El número con que el firmware conoce la sesión.
    numero: u32,
    abierta: bool,
    ancho: u32,
    alto: u32,
    control: Control,
    nivel: u32,
    ordenes: BuferVideo,
    referencias: BuferVideo,
    salida: BuferVideo,
    respuesta: BuferVideo,
    cabeceras: Vec<u8>,
    /// Cuadros desde el último clave, cuántos claves van y cuántos en total.
    cuenta: u32,
    idr: u32,
    total: u32,
    pedir_clave: bool,
    en_vuelo_clave: bool,
}

/// Lados múltiplos de 16.
fn bloques(lado: u32) -> u32 {
    lado.next_multiple_of(16)
}

/// El paso de las imágenes reconstruidas.
fn paso_reconstruido(ancho: u32) -> u32 {
    bloques(ancho).next_multiple_of(256)
}

impl Codificador {
    pub fn nuevo(memorias: &Memorias, numero: u32, cliente: u32, pedido: Pedido) -> R<Codificador> {
        let Pedido { h265, av1, ancho, alto, diez, control } = pedido;
        if h265 || av1 || diez {
            return Err(Falla::nueva("video: el VCE solo codifica H.264 de 8 bits"));
        }
        if ancho < 128 || alto < 128 || ancho > ANCHO_MAXIMO || alto > ALTO_MAXIMO || ancho % 2 != 0 || alto % 2 != 0 {
            return Err(Falla::nueva(format!(
                "video: no se codifica {ancho}×{alto}: lados pares, de 128×128 a {ANCHO_MAXIMO}×{ALTO_MAXIMO}"
            )));
        }
        let nivel = nivel(false, bloques(ancho), bloques(alto));
        let cabeceras = escritura::h264(&Forma {
            ancho,
            alto,
            ancho_codificado: bloques(ancho),
            alto_codificado: bloques(alto),
            diez: false,
            nivel,
            cuantizador_variable: control.con_tasa(),
            bits_de_cuadro: BITS_DE_CUADRO,
            control_de_filtro: false,
        });
        let paso = paso_reconstruido(ancho) as usize;
        // Dos imágenes (la de referencia y la que se reconstruye).
        let imagenes = 2 * paso * alto.next_multiple_of(32) as usize * 3 / 2;
        let auxiliar = (FILAS_AUXILIARES * FILA_AUXILIAR) as usize;
        let bytes = u64::from(bloques(ancho)) * u64::from(bloques(alto)) * 3 / 2;
        Ok(Codificador {
            cliente,
            numero,
            abierta: false,
            ancho,
            alto,
            control,
            nivel,
            ordenes: memorias.reservar_video(ORDENES, 4096)?,
            referencias: memorias.reservar_video((auxiliar + imagenes).next_multiple_of(4096), 4096)?,
            salida: memorias.reservar_video((bytes.max(1 << 20) as usize).next_multiple_of(4096), 4096)?,
            respuesta: memorias.reservar_video(RESPUESTA, 4096)?,
            cabeceras,
            cuenta: 0,
            idr: 0,
            total: 0,
            pedir_clave: true,
            en_vuelo_clave: false,
        })
    }

    fn empezar(&self, operacion: u32) -> Paquetes {
        let mut p = Paquetes(Vec::with_capacity(160));
        p.poner(SESION, &[self.numero]);
        p.poner(TAREA, &[0xffff_ffff, operacion, 0, 0, 0, 0]);
        p
    }

    fn retorno(&self, p: &mut Paquetes) {
        let [alta, baja] = mitades(self.respuesta.direccion());
        p.poner(RETORNO, &[alta, baja, 1]);
    }

    fn tasa(&self, p: &mut Paquetes) {
        let (metodo, media, maximo, q) = match self.control {
            Control::Fijo(q) => (TASA_FIJA, 0, 0, q),
            Control::Constante(b) => (TASA_CONSTANTE, b, b, CUANTIZADOR),
            Control::Variable { media, maximo } => (TASA_VARIABLE, media, maximo, CUANTIZADOR),
        };
        let fraccion = (u64::from(maximo % CUADROS_POR_SEGUNDO) << 32) / u64::from(CUADROS_POR_SEGUNDO);
        p.poner(
            TASA,
            &[
                metodo,
                media,
                maximo,
                CUADROS_POR_SEGUNDO,
                GRUPO,
                q,
                q,
                q,
                // El depósito guarda un segundo, y empieza a tres cuartos.
                media,
                1,
                48,
                0,
                0,
                media / CUADROS_POR_SEGUNDO,
                maximo / CUADROS_POR_SEGUNDO,
                fraccion as u32,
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
    }

    /// La configuración de una sesión recién creada.
    fn configurar(&self, p: &mut Paquetes) {
        self.tasa(p);
        p.poner(EXTENSION, &[3]);
        // Búsqueda de movimiento del ajuste rápido.
        p.poner(MOVIMIENTO, &[1, 1, 1, 0, 0, 2, 16, 16, 16, 16, 0, 0, 0, 254, 0, 0, 0, 0, 4, 4, 0, 0, 0, 0]);
        p.poner(RDO, &[0; 17]);
        let macrobloques = (bloques(self.ancho) / 16) * (bloques(self.alto) / 16);
        p.poner(
            CONTROL_DE_IMAGEN,
            &[
                0, // predicción intra restringida
                1, // CABAC
                0,
                0, // el filtro, encendido y sin ajustes
                0,
                0,
                0,
                (bloques(self.ancho) - self.ancho) / 2,
                0,
                (bloques(self.alto) - self.alto) / 2,
                macrobloques,
                0,
                0,
                0,
                2, // pic_order_cnt_type
                0,
                0,
                0,
                0x40, // constraint_set1
                0,
                0,
                1, // una referencia
                1,
                1,
                1,
                1, // una rebanada por cuadro
                0,
            ],
        );
    }

    /// Dónde está la imagen reconstruida del hueco `n` dentro de las
    /// referencias: su luz y su color.
    fn hueco(&self, n: u32) -> (u32, u32) {
        let paso = paso_reconstruido(self.ancho);
        let filas = bloques(self.alto);
        let luz = FILAS_AUXILIARES * FILA_AUXILIAR + n * (paso * (filas + filas / 2));
        (luz, luz + paso * filas)
    }
}

impl Sesion for Codificador {
    fn cliente(&self) -> u32 {
        self.cliente
    }

    fn forma(&self) -> (u32, u32, bool) {
        (self.ancho, self.alto, false)
    }

    fn abierta(&self) -> bool {
        self.abierta
    }

    fn dar_por_abierta(&mut self) {
        self.abierta = true;
    }

    fn olvidar(&mut self) {
        self.abierta = false;
        self.pedir_clave = true;
    }

    fn ordenes(&self) -> &BuferVideo {
        &self.ordenes
    }

    fn inicio(&mut self) -> Vec<u32> {
        self.pedir_clave = true;
        let paso = paso_reconstruido(self.ancho);
        let mut p = self.empezar(ABRIR);
        p.poner(
            CREAR,
            &[
                0,
                PERFIL_MAIN,
                self.nivel,
                0,
                bloques(self.ancho),
                bloques(self.alto),
                paso,
                paso,
                bloques(self.alto) / 8,
                0x0100_0201,
                0,
                0,
                0,
                0,
            ],
        );
        self.configurar(&mut p);
        self.retorno(&mut p);
        p.0
    }

    fn cuadro(&mut self, origen: &Origen, clave: bool) -> Vec<u32> {
        let clave = clave || self.pedir_clave;
        if clave {
            self.cuenta = 0;
        }
        self.en_vuelo_clave = clave;
        limpiar(&self.respuesta, 0, RESPUESTA);

        let mut p = self.empezar(CODIFICAR);
        p.poner(CONTEXTO, &mitades(self.referencias.direccion()));
        let largo = u32::try_from(self.salida.largo()).unwrap_or(u32::MAX);
        let [alta, baja] = mitades(self.salida.direccion());
        p.poner(FLUJO, &[alta, baja, largo]);
        let mut auxiliares = [FILA_AUXILIAR; (2 * FILAS_AUXILIARES) as usize];
        for (i, lugar) in auxiliares.iter_mut().take(FILAS_AUXILIARES as usize).enumerate() {
            *lugar = i as u32 * FILA_AUXILIAR;
        }
        p.poner(AUXILIAR, &auxiliares);

        let [luz_alta, luz_baja] = mitades(origen.luz);
        let [color_alta, color_baja] = mitades(origen.color);
        let tipo = if clave { TIPO_IDR } else { TIPO_P };
        let mut d = alloc::vec![
            0,
            0,
            largo,
            0,
            0,
            0,
            0,
            luz_alta,
            luz_baja,
            color_alta,
            color_baja,
            bloques(self.alto),
            origen.paso,
            origen.paso,
            // Entrada lineal y las dos tuberías.
            0,
            0,
            tipo,
            u32::from(clave),
            self.idr % 0x10000,
            0,
            1,
            0,
            0,
            0,
            0,
        ];
        // Ni cambios en la lista de referencias ni marcas.
        d.extend([0; 8 + 12 + 8]);
        // La referencia: el hueco del cuadro anterior.
        let (ref_luz, ref_color) =
            if clave { (SIN_REFERENCIA, SIN_REFERENCIA) } else { self.hueco(self.cuenta.wrapping_sub(1) % 2) };
        d.extend([0, 0, 0, 0, ref_luz, ref_color]);
        d.extend([0, 0, 0, 0, SIN_REFERENCIA, SIN_REFERENCIA]);
        d.extend([0, 0, 0, 0, SIN_REFERENCIA, SIN_REFERENCIA]);
        let (luz, color) = self.hueco(self.cuenta % 2);
        let restan = GRUPO - 1 - self.cuenta % GRUPO;
        d.extend([luz, color, 0, 0, 0, 0, 0]);
        d.extend([self.total, self.cuenta % (1 << BITS_DE_CUADRO), self.cuenta.wrapping_mul(2)]);
        d.extend([u32::from(clave), restan, 0, 0, 0]);
        // Cuantización adaptativa apagada.
        d.extend([0; 10]);
        p.poner(CUADRO, &d);
        self.retorno(&mut p);
        p.0
    }

    fn recoger(&mut self, regs: &dyn Registros) -> R<Codificado> {
        invalidar_hdp(regs);
        let palabra = |i: usize| sacar32(&self.respuesta, i * 4);
        let (estado, hasta, desde) = (palabra(1), palabra(4), palabra(9));
        let largo = hasta.saturating_sub(desde) as usize;
        if estado == 0 || largo == 0 || largo > self.salida.largo() {
            self.pedir_clave = true;
            return Err(Falla::nueva(format!(
                "video: el codificador no entregó el cuadro (estado {estado:#x}, de {desde:#x} a {hasta:#x}, búfer de {:#x})",
                self.salida.largo()
            )));
        }
        let clave = self.en_vuelo_clave;
        let mut datos = if clave { self.cabeceras.clone() } else { Vec::new() };
        let previo = datos.len();
        datos.resize(previo + largo, 0);
        for (i, trozo) in datos[previo..].chunks_mut(4).enumerate() {
            let p = sacar32(&self.salida, i * 4).to_le_bytes();
            trozo.copy_from_slice(&p[..trozo.len()]);
        }
        if clave {
            self.idr = self.idr.wrapping_add(1);
            self.pedir_clave = false;
        }
        self.cuenta = self.cuenta.wrapping_add(1);
        self.total = self.total.wrapping_add(1);
        Ok(Codificado { datos, clave })
    }

    fn cierre(&mut self) -> Vec<u32> {
        let mut p = self.empezar(CERRAR);
        self.retorno(&mut p);
        p.poner(DESTRUIR, &[]);
        p.0
    }

    fn del_vce(&self) -> bool {
        true
    }
}
