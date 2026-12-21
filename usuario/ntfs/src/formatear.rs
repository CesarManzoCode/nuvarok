//! El formateador: escribe en un aparato un volumen NTFS 3.1 válido, con todos
//! los archivos de sistema (`$MFT`, `$MFTMirr`, `$LogFile`, `$Volume`,
//! `$AttrDef`, raíz, `$Bitmap`, `$Boot`, `$BadClus`, `$Secure`, `$UpCase`,
//! `$Extend` con `$ObjId` y `$Reparse`).
//!
//! Usa el mismo código de escritura que el montaje (asignación, registros,
//! índices): primero deja la geometría y los lugares fijos (arranque, `$MFT`,
//! espejo, mapa de bits), arma un volumen mínimo en memoria y con él crea lo
//! demás.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{ErrorArchivos, Tiempo};
use comun::bloques::AparatoBloques;

use crate::bytes::*;
use crate::ejecuciones::{self, Ejecucion};
use crate::fichero::*;
use crate::formato::*;
use crate::indice::*;
use crate::registro::*;
use crate::seguridad::*;
use crate::texto;
use crate::volumen::{Dev, Geometria, R, Volumen};

/// Lo que se puede elegir al formatear.
#[derive(Clone, Debug)]
pub struct OpcionesFormato {
    /// Etiqueta del volumen (UTF-8, hasta 128 caracteres).
    pub etiqueta: Vec<u8>,
    /// Bytes por clúster: potencia de dos entre el tamaño de bloque del
    /// aparato y 65536. Por omisión, 4096.
    pub tam_cluster: u32,
    /// Bytes por registro de la MFT: 1024 o 4096. Por omisión, 1024.
    pub tam_registro: u32,
    /// La hora que llevan todos los archivos creados.
    pub hora: Tiempo,
    /// Número de serie del volumen.
    pub numero_serie: u64,
}

impl Default for OpcionesFormato {
    fn default() -> OpcionesFormato {
        OpcionesFormato {
            etiqueta: Vec::new(),
            tam_cluster: 4096,
            tam_registro: 1024,
            hora: Tiempo::ORIGEN,
            numero_serie: 0x4E55_5641_524F_4B01,
        }
    }
}

/// Un formateo que falló: el aparato vuelve a quien lo dio.
pub struct ErrorFormato<B> {
    pub aparato: B,
    pub error: ErrorArchivos,
}

/// Lo menos que mide un aparato para formatearlo.
pub const MINIMO_FORMATO: u64 = 4 * 1024 * 1024;
/// Registros con que nace la MFT.
const REGISTROS_INICIALES: u64 = 64;
const TAM_ARRANQUE: u64 = 8192;

/// Dónde va cada cosa fija del volumen, en clústeres.
struct Plan {
    arranque_cl: u64,
    mft_lcn: u64,
    mft_cl: u64,
    espejo_lcn: u64,
    espejo_cl: u64,
    bitmap_lcn: u64,
    bitmap_cl: u64,
    bitmap_bytes: u64,
    log_bytes: u64,
}

fn codificar_tam(bytes: u32, cluster: u32) -> u8 {
    if bytes >= cluster {
        (bytes / cluster) as u8
    } else {
        (256 - bytes.trailing_zeros()) as u8
    }
}

fn clusteres_de(bytes: u64, cl: u64) -> u64 {
    (bytes + cl - 1) / cl
}

/// Formatea el aparato entero como NTFS 3.1. Borra lo que hubiera.
pub fn formatear<B: AparatoBloques>(aparato: B, op: &OpcionesFormato) -> Result<B, ErrorFormato<B>> {
    let bloque = aparato.tamano_bloque() as u64;
    let bytes_aparato = aparato.cantidad_bloques().saturating_mul(bloque);
    let comprobado = (|| -> R<(Geometria, Plan)> {
        if !matches!(bloque, 512 | 1024 | 2048 | 4096) {
            return Err(ErrorArchivos::NoSoportado);
        }
        if aparato.solo_lectura() {
            return Err(ErrorArchivos::SoloLectura);
        }
        if op.tam_cluster < bloque as u32 || !op.tam_cluster.is_power_of_two() || op.tam_cluster > 65536 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if !matches!(op.tam_registro, 1024 | 4096) {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if op.etiqueta.len() > 128 {
            return Err(ErrorArchivos::NombreLargo);
        }
        if bytes_aparato < MINIMO_FORMATO {
            return Err(ErrorArchivos::SinEspacio);
        }
        let spc = (op.tam_cluster as u64 / bloque).max(1);
        let total_sectores = (bytes_aparato / bloque - 1) / spc * spc;
        let total_clusteres = total_sectores / spc;
        let cl = op.tam_cluster as u64;
        let tam_indice = 4096u32;
        let g = Geometria {
            bytes_sector: bloque as u32,
            bytes_cluster: op.tam_cluster,
            total_sectores,
            total_clusteres,
            mft_lcn: 0,
            espejo_lcn: 0,
            tam_registro: op.tam_registro,
            tam_indice,
            serie: op.numero_serie,
        };
        let arranque_cl = clusteres_de(TAM_ARRANQUE, cl);
        let mft_lcn = arranque_cl;
        let mft_cl = clusteres_de(REGISTROS_INICIALES * op.tam_registro as u64, cl);
        let espejo_cl = clusteres_de(4 * op.tam_registro as u64, cl);
        let espejo_lcn = total_clusteres / 2;
        let bitmap_bytes = alinear((total_clusteres + 7) / 8, 8);
        let bitmap_cl = clusteres_de(bitmap_bytes, cl);
        let bitmap_lcn = mft_lcn + total_clusteres / 8;
        if bitmap_lcn + bitmap_cl >= espejo_lcn {
            return Err(ErrorArchivos::SinEspacio);
        }
        let log_bytes = alinear((bytes_aparato / 64).clamp(256 * 1024, 8 * 1024 * 1024), cl);
        let mut g = g;
        g.mft_lcn = mft_lcn;
        g.espejo_lcn = espejo_lcn;
        Ok((g, Plan { arranque_cl, mft_lcn, mft_cl, espejo_lcn, espejo_cl, bitmap_lcn, bitmap_cl, bitmap_bytes, log_bytes }))
    })();
    let (g, plan) = match comprobado {
        Ok(x) => x,
        Err(e) => return Err(ErrorFormato { aparato, error: e }),
    };
    let mut v = Volumen::para_formatear(aparato, g, &plan);
    let r = v.construir(&plan, op);
    let mut aparato = v.dev.aparato;
    match r {
        Ok(()) => match aparato.vaciar() {
            Ok(()) => Ok(aparato),
            Err(e) => Err(ErrorFormato { aparato, error: e.into() }),
        },
        Err(e) => Err(ErrorFormato { aparato, error: e }),
    }
}

impl<B: AparatoBloques> Volumen<B> {
    /// Un volumen sin nada escrito todavía, con los lugares fijos puestos.
    fn para_formatear(aparato: B, g: Geometria, plan: &Plan) -> Volumen<B> {
        Volumen {
            dev: Dev::nuevo(aparato),
            g,
            solo_lectura: false,
            motivo: None,
            opciones: comun::archivos::OpcionesMontaje::LECTURA_ESCRITURA,
            detalle: None,
            ahora: Tiempo::ORIGEN,
            mft_runs: vec![Ejecucion { vcn: 0, lcn: Some(plan.mft_lcn), largo: plan.mft_cl }],
            mft_tam: REGISTROS_INICIALES * g.tam_registro as u64,
            espejo_runs: vec![Ejecucion { vcn: 0, lcn: Some(plan.espejo_lcn), largo: plan.espejo_cl }],
            bitmap_runs: vec![Ejecucion { vcn: 0, lcn: Some(plan.bitmap_lcn), largo: plan.bitmap_cl }],
            bitmap_tam: plan.bitmap_bytes,
            mayus: texto::tabla_mayusculas(),
            version: (3, 1),
            etiqueta: comun::archivos::Etiqueta::VACIA,
            libres: None,
            proximo_cluster: plan.bitmap_lcn + plan.bitmap_cl,
            proximo_registro: REG_PRIMER_USUARIO,
            zona_mft_fin: plan.mft_lcn + g.total_clusteres / 8,
            huerfanos: Vec::new(),
            por_copiar: Vec::new(),
            cursores: Vec::new(),
            siguiente_cursor: 3,
            reparse: None,
            idobjeto: None,
            marcado_sucio: false,
            nombres_cortos: false,
        }
    }

    // ---- Ayudas ----------------------------------------------------------

    fn escribir_ceros(&mut self, desde: u64, largo: u64) -> R<()> {
        let trozo = vec![0u8; 65536];
        let mut hecho = 0u64;
        while hecho < largo {
            let n = (largo - hecho).min(trozo.len() as u64) as usize;
            self.dev.escribir(desde + hecho, &trozo[..n])?;
            hecho += n as u64;
        }
        Ok(())
    }

    /// Un atributo no residente con ese contenido (o `largo` bytes de
    /// `relleno`), con sus clústeres ya reservados y escritos.
    fn atributo_no_res(&mut self, tipo: u32, nombre: &[u16], contenido: Option<&[u8]>, largo: u64, relleno: u8) -> R<Atributo> {
        let cl = self.g.bytes_cluster as u64;
        let n_cl = clusteres_de(largo, cl);
        let tramos = self.asignar_clusteres(n_cl, None)?;
        let mut runs: Vec<Ejecucion> = Vec::new();
        for &(l, c) in &tramos {
            ejecuciones::agregar(&mut runs, Some(l), c);
        }
        let mut pos = 0u64;
        let trozo_relleno = vec![relleno; 65536];
        while pos < n_cl * cl {
            let n = ((n_cl * cl - pos).min(65536)) as usize;
            match contenido {
                Some(c) => {
                    let mut b = vec![0u8; n];
                    let desde = (pos as usize).min(c.len());
                    let hasta = (pos as usize + n).min(c.len());
                    b[..hasta - desde].copy_from_slice(&c[desde..hasta]);
                    self.dev.escribir_runs(&runs, cl, pos, &b)?;
                }
                None => self.dev.escribir_runs(&runs, cl, pos, &trozo_relleno[..n])?,
            }
            pos += n as u64;
        }
        Ok(Atributo {
            tipo,
            nombre: nombre.to_vec(),
            banderas: 0,
            id: 0,
            indexado: 0,
            datos: Datos::No(NoRes { runs, asignado: n_cl * cl, real: largo, inicializado: largo, comprimido: 0, unidad: 0 }),
        })
    }

    fn secuencia_de(n: u64) -> u16 {
        if n < 12 { n.max(1) as u16 } else { 1 }
    }

    /// Crea y guarda un archivo de sistema con su `$STANDARD_INFORMATION`.
    fn sistema(&mut self, n: u64, banderas: u16, atributos_win: u32, seguridad: u32, resto: Vec<Atributo>) -> R<Fichero> {
        let t = texto::a_ntfs(self.ahora);
        let mut f = Fichero::nuevo(n, Self::secuencia_de(n), REG_EN_USO | banderas);
        f.agregar(Atributo::residente(TIPO_INFO_ESTANDAR, &[], armar_info_estandar([t; 4], atributos_win, seguridad)));
        for a in resto {
            f.agregar(a);
        }
        self.guardar(&mut f)?;
        Ok(f)
    }

    /// Le pone a un archivo de sistema su `$FILE_NAME` y lo mete en el índice
    /// de su directorio.
    fn registrar(&mut self, n: u64, nombre: &str, padre: u64, directorio: bool, vista: bool) -> R<()> {
        let mut f = self.cargar(n)?;
        let t = f.tiempos();
        let (asignado, real) = if directorio {
            let tam = f.buscar(TIPO_ASIGNACION_INDICE, &NOMBRE_I30).map(|i| f.atributos[i].tam()).unwrap_or(0);
            (tam, tam)
        } else {
            match f.datos_sin_nombre().map(|i| &f.atributos[i]) {
                Some(a) => match &a.datos {
                    Datos::Res(v) => (0, v.len() as u64),
                    Datos::No(x) => (x.asignado, x.real),
                },
                None => (0, 0),
            }
        };
        let seq_padre = if padre == n { f.secuencia } else { Self::secuencia_de(padre) };
        let nombre_u = unidades_ascii(nombre);
        let n_a = NombreArchivo {
            padre: referencia(padre, seq_padre),
            creacion: t[0],
            modificacion: t[1],
            cambio: t[2],
            acceso: t[3],
            asignado,
            real,
            banderas: (f.atributos_archivo() & 0xFFFF)
                | if directorio { ARCH_DIRECTORIO_INDICE } else { 0 }
                | if vista { ARCH_VISTA_INDICE } else { 0 },
            reanalisis: 0,
            espacio: if texto::es_nombre_8_3(&nombre_u) { ESPACIO_WIN32_Y_DOS } else { ESPACIO_WIN32 },
            nombre: nombre_u,
        };
        let valor = armar_nombre(&n_a);
        let mut a = Atributo::residente(TIPO_NOMBRE, &[], valor.clone());
        a.indexado = 1;
        f.agregar(a);
        self.guardar(&mut f)?;
        let mut fp = if padre == n { f.clone() } else { self.cargar(padre)? };
        self.indice_insertar(&mut fp, &NOMBRE_I30, entrada_nombre(referencia(n, f.secuencia), &valor))?;
        self.guardar(&mut fp)
    }

    // ---- Construcción ----------------------------------------------------

    fn construir(&mut self, plan: &Plan, op: &OpcionesFormato) -> R<()> {
        let g = self.g;
        let cl = g.bytes_cluster as u64;
        let rec = g.tam_registro as u64;
        self.ahora = op.hora;
        // 1. Sector de arranque (y su copia en el último sector).
        let mut arranque = vec![0u8; g.bytes_sector as usize];
        arranque[0] = 0xEB;
        arranque[1] = 0x52;
        arranque[2] = 0x90;
        arranque[3..11].copy_from_slice(b"NTFS    ");
        e16(&mut arranque, 0x0B, g.bytes_sector as u16);
        arranque[0x0D] = (g.bytes_cluster / g.bytes_sector) as u8;
        arranque[0x15] = 0xF8;
        e16(&mut arranque, 0x18, 63);
        e16(&mut arranque, 0x1A, 255);
        e32(&mut arranque, 0x24, 0x0080_0080);
        e64(&mut arranque, 0x28, g.total_sectores);
        e64(&mut arranque, 0x30, g.mft_lcn);
        e64(&mut arranque, 0x38, g.espejo_lcn);
        arranque[0x40] = codificar_tam(g.tam_registro, g.bytes_cluster);
        arranque[0x44] = codificar_tam(g.tam_indice, g.bytes_cluster);
        e64(&mut arranque, 0x48, g.serie);
        // Un programa de arranque mínimo: detiene el procesador.
        arranque[0x54..0x58].copy_from_slice(&[0xFA, 0xF4, 0xEB, 0xFC]);
        let n = arranque.len();
        arranque[n - 2] = 0x55;
        arranque[n - 1] = 0xAA;
        self.escribir_ceros(0, plan.arranque_cl * cl)?;
        self.dev.escribir(0, &arranque)?;
        self.dev.escribir(g.total_sectores * g.bytes_sector as u64, &arranque)?;
        // 2. Mapa de bits: ceros, y marcados como usados los bits que sobran.
        let mut bits = vec![0u8; plan.bitmap_bytes as usize];
        for b in g.total_clusteres..plan.bitmap_bytes * 8 {
            bits[(b / 8) as usize] |= 1 << (b % 8);
        }
        self.dev.escribir(plan.bitmap_lcn * cl, &bits)?;
        let resto = plan.bitmap_cl * cl - plan.bitmap_bytes;
        if resto > 0 {
            self.escribir_ceros(plan.bitmap_lcn * cl + plan.bitmap_bytes, resto)?;
        }
        self.marcar_clusteres(0, plan.arranque_cl, true)?;
        self.marcar_clusteres(plan.mft_lcn, plan.mft_cl, true)?;
        self.marcar_clusteres(plan.espejo_lcn, plan.espejo_cl, true)?;
        self.marcar_clusteres(plan.bitmap_lcn, plan.bitmap_cl, true)?;
        // 3. La MFT y su espejo, vacíos.
        self.escribir_ceros(plan.mft_lcn * cl, plan.mft_cl * cl)?;
        self.escribir_ceros(plan.espejo_lcn * cl, plan.espejo_cl * cl)?;
        for n in 16..24 {
            let libre = registro_libre(rec as usize, n, 1);
            self.escribir_registro_crudo(n, &libre)?;
        }
        // 4. Los archivos de sistema.
        let oculto_sistema = ARCH_OCULTO | ARCH_SISTEMA;
        let sist = SEGURIDAD_SISTEMA;
        // $MFT (0): datos, y su mapa de bits.
        let bits_mft = {
            let mut b = vec![0u8; 8];
            for n in 0..24 {
                b[n / 8] |= 1 << (n % 8);
            }
            b
        };
        let datos_mft = Atributo {
            tipo: TIPO_DATOS,
            nombre: Vec::new(),
            banderas: 0,
            id: 0,
            indexado: 0,
            datos: Datos::No(NoRes {
                runs: self.mft_runs.clone(),
                asignado: plan.mft_cl * cl,
                real: REGISTROS_INICIALES * rec,
                inicializado: REGISTROS_INICIALES * rec,
                comprimido: 0,
                unidad: 0,
            }),
        };
        let mapa_mft = self.atributo_no_res(TIPO_MAPA_BITS, &[], Some(&bits_mft), 8, 0)?;
        self.sistema(REG_MFT, 0, oculto_sistema, sist, vec![datos_mft, mapa_mft])?;
        // $MFTMirr (1).
        let datos_espejo = Atributo {
            tipo: TIPO_DATOS,
            nombre: Vec::new(),
            banderas: 0,
            id: 0,
            indexado: 0,
            datos: Datos::No(NoRes {
                runs: self.espejo_runs.clone(),
                asignado: plan.espejo_cl * cl,
                real: 4 * rec,
                inicializado: 4 * rec,
                comprimido: 0,
                unidad: 0,
            }),
        };
        self.sistema(REG_ESPEJO, 0, oculto_sistema, sist, vec![datos_espejo])?;
        // $LogFile (2): vacío (todo 0xFF).
        let log = self.atributo_no_res(TIPO_DATOS, &[], None, plan.log_bytes, 0xFF)?;
        self.sistema(REG_LOG, 0, oculto_sistema, sist, vec![log])?;
        // $Volume (3).
        let mut nombre_vol = Vec::new();
        if !op.etiqueta.is_empty() {
            let u = texto::utf8_a_utf16(&op.etiqueta).ok_or(ErrorArchivos::NombreInvalido)?;
            for c in u {
                nombre_vol.extend_from_slice(&c.to_le_bytes());
            }
        }
        let mut info_vol = vec![0u8; 12];
        info_vol[8] = 3;
        info_vol[9] = 1;
        self.sistema(
            REG_VOLUMEN,
            0,
            oculto_sistema,
            sist,
            vec![
                Atributo::residente(TIPO_NOMBRE_VOLUMEN, &[], nombre_vol),
                Atributo::residente(TIPO_INFO_VOLUMEN, &[], info_vol),
                Atributo::residente(TIPO_DATOS, &[], Vec::new()),
            ],
        )?;
        // $AttrDef (4).
        let def = definiciones_de_atributos();
        let a_def = self.atributo_no_res(TIPO_DATOS, &[], Some(&def), def.len() as u64, 0)?;
        self.sistema(REG_ATTRDEF, 0, oculto_sistema, sist, vec![a_def])?;
        // Raíz (5).
        let raiz_i = raiz_nueva(TIPO_NOMBRE, COLACION_NOMBRE, g.tam_indice, g.bytes_cluster);
        self.sistema(
            REG_RAIZ,
            REG_DIRECTORIO,
            oculto_sistema,
            SEGURIDAD_USUARIOS,
            vec![Atributo::residente(TIPO_RAIZ_INDICE, &NOMBRE_I30, raiz_i)],
        )?;
        // $Bitmap (6).
        let datos_bitmap = Atributo {
            tipo: TIPO_DATOS,
            nombre: Vec::new(),
            banderas: 0,
            id: 0,
            indexado: 0,
            datos: Datos::No(NoRes {
                runs: self.bitmap_runs.clone(),
                asignado: plan.bitmap_cl * cl,
                real: plan.bitmap_bytes,
                inicializado: plan.bitmap_bytes,
                comprimido: 0,
                unidad: 0,
            }),
        };
        self.sistema(REG_BITMAP, 0, oculto_sistema, sist, vec![datos_bitmap])?;
        // $Boot (7).
        let datos_arranque = Atributo {
            tipo: TIPO_DATOS,
            nombre: Vec::new(),
            banderas: 0,
            id: 0,
            indexado: 0,
            datos: Datos::No(NoRes {
                runs: vec![Ejecucion { vcn: 0, lcn: Some(0), largo: plan.arranque_cl }],
                asignado: plan.arranque_cl * cl,
                real: TAM_ARRANQUE,
                inicializado: TAM_ARRANQUE,
                comprimido: 0,
                unidad: 0,
            }),
        };
        self.sistema(REG_ARRANQUE, 0, oculto_sistema, sist, vec![datos_arranque])?;
        // $BadClus (8): sin clústeres malos; el flujo `$Bad` es un hueco del tamaño del volumen.
        let malos = Atributo {
            tipo: TIPO_DATOS,
            nombre: unidades_ascii("$Bad"),
            banderas: ATR_DISPERSO,
            id: 0,
            indexado: 0,
            datos: Datos::No(NoRes {
                runs: vec![Ejecucion { vcn: 0, lcn: None, largo: g.total_clusteres }],
                asignado: g.total_clusteres * cl,
                real: g.total_clusteres * cl,
                inicializado: 0,
                comprimido: 0,
                unidad: 4,
            }),
        };
        self.sistema(REG_MALOS, 0, oculto_sistema, sist, vec![Atributo::residente(TIPO_DATOS, &[], Vec::new()), malos])?;
        // $Secure (9).
        self.crear_seguro(oculto_sistema)?;
        // $UpCase (10).
        let mut tabla = Vec::with_capacity(131072);
        for u in &self.mayus {
            tabla.extend_from_slice(&u.to_le_bytes());
        }
        let a_up = self.atributo_no_res(TIPO_DATOS, &[], Some(&tabla), 131072, 0)?;
        self.sistema(REG_MAYUSCULAS, 0, oculto_sistema, sist, vec![a_up])?;
        // $Extend (11).
        let raiz_ext = raiz_nueva(TIPO_NOMBRE, COLACION_NOMBRE, g.tam_indice, g.bytes_cluster);
        self.sistema(
            REG_EXTENDIDO,
            REG_DIRECTORIO,
            oculto_sistema,
            sist,
            vec![Atributo::residente(TIPO_RAIZ_INDICE, &NOMBRE_I30, raiz_ext)],
        )?;
        // Registros reservados 12 a 15: en uso y vacíos, como los deja Windows.
        for n in 12..16 {
            self.sistema(n, 0, oculto_sistema, sist, vec![Atributo::residente(TIPO_DATOS, &[], Vec::new())])?;
        }
        // $ObjId y $Reparse, índices de vista dentro de $Extend.
        let (n_obj, _) = self.asignar_registro()?;
        let raiz_o = raiz_nueva(0, COLACION_ENTEROS, g.tam_indice, g.bytes_cluster);
        self.sistema(n_obj, REG_VISTA, oculto_sistema | ARCH_VISTA_INDICE, sist, vec![Atributo::residente(TIPO_RAIZ_INDICE, &unidades_ascii("$O"), raiz_o)])?;
        let (n_rep, _) = self.asignar_registro()?;
        let raiz_r = raiz_nueva(0, COLACION_ENTEROS, g.tam_indice, g.bytes_cluster);
        self.sistema(n_rep, REG_VISTA, oculto_sistema | ARCH_VISTA_INDICE, sist, vec![Atributo::residente(TIPO_RAIZ_INDICE, &unidades_ascii("$R"), raiz_r)])?;
        // 5. Los nombres, en el índice de la raíz y en el de `$Extend`.
        self.registrar(REG_RAIZ, ".", REG_RAIZ, true, false)?;
        self.registrar(REG_MFT, "$MFT", REG_RAIZ, false, false)?;
        self.registrar(REG_ESPEJO, "$MFTMirr", REG_RAIZ, false, false)?;
        self.registrar(REG_LOG, "$LogFile", REG_RAIZ, false, false)?;
        self.registrar(REG_VOLUMEN, "$Volume", REG_RAIZ, false, false)?;
        self.registrar(REG_ATTRDEF, "$AttrDef", REG_RAIZ, false, false)?;
        self.registrar(REG_BITMAP, "$Bitmap", REG_RAIZ, false, false)?;
        self.registrar(REG_ARRANQUE, "$Boot", REG_RAIZ, false, false)?;
        self.registrar(REG_MALOS, "$BadClus", REG_RAIZ, false, false)?;
        self.registrar(REG_SEGURO, "$Secure", REG_RAIZ, false, true)?;
        self.registrar(REG_MAYUSCULAS, "$UpCase", REG_RAIZ, false, false)?;
        self.registrar(REG_EXTENDIDO, "$Extend", REG_RAIZ, true, false)?;
        self.registrar(n_obj, "$ObjId", REG_EXTENDIDO, false, true)?;
        self.registrar(n_rep, "$Reparse", REG_EXTENDIDO, false, true)?;
        // 6. La etiqueta y el resto de lo que sabe el montaje.
        self.etiqueta = comun::archivos::Etiqueta::nueva(&op.etiqueta);
        self.reparse = Some(n_rep);
        self.idobjeto = Some(n_obj);
        // La MFT (y su espejo) quedan con el contenido definitivo de los cuatro primeros registros.
        let mut f0 = self.cargar(REG_MFT)?;
        self.guardar(&mut f0)?;
        Ok(())
    }

    /// `$Secure` con los dos descriptores predeterminados en `$SDS`, `$SDH` y `$SII`.
    fn crear_seguro(&mut self, atributos_win: u32) -> R<()> {
        let g = self.g;
        let descriptores = descriptores_predeterminados();
        let mut sds: Vec<u8> = Vec::new();
        let mut ubicados: Vec<(u32, u32, u64, u32)> = Vec::new();
        for (id, d) in &descriptores {
            let desp = sds.len() as u64;
            let e = entrada_sds(*id, desp, d);
            ubicados.push((resumen(d), *id, desp, (20 + d.len()) as u32));
            sds.extend_from_slice(&e);
        }
        let usado = sds.len();
        let mut flujo = vec![0u8; DESPLAZAMIENTO_COPIA_SDS as usize + usado];
        flujo[..usado].copy_from_slice(&sds);
        flujo[DESPLAZAMIENTO_COPIA_SDS as usize..].copy_from_slice(&sds);
        let a_sds = self.atributo_no_res(TIPO_DATOS, &unidades_ascii("$SDS"), Some(&flujo), flujo.len() as u64, 0)?;
        let raiz_sdh = raiz_nueva(0, COLACION_HASH_SEGURIDAD, g.tam_indice, g.bytes_cluster);
        let raiz_sii = raiz_nueva(0, COLACION_ENTERO, g.tam_indice, g.bytes_cluster);
        let mut f = self.sistema(
            REG_SEGURO,
            REG_VISTA,
            atributos_win | ARCH_VISTA_INDICE,
            SEGURIDAD_SISTEMA,
            vec![
                a_sds,
                Atributo::residente(TIPO_RAIZ_INDICE, &unidades_ascii("$SDH"), raiz_sdh),
                Atributo::residente(TIPO_RAIZ_INDICE, &unidades_ascii("$SII"), raiz_sii),
            ],
        )?;
        for (hash, id, desp, largo) in ubicados {
            let mut clave_h = vec![0u8; 8];
            e32(&mut clave_h, 0, hash);
            e32(&mut clave_h, 4, id);
            let mut dato = vec![0u8; 0x18];
            e32(&mut dato, 0, hash);
            e32(&mut dato, 4, id);
            e64(&mut dato, 8, desp);
            e32(&mut dato, 0x10, largo);
            e32(&mut dato, 0x14, 0x0049_0049);
            self.indice_insertar(&mut f, &unidades_ascii("$SDH"), entrada_vista(&clave_h, &dato))?;
            let mut clave_i = vec![0u8; 4];
            e32(&mut clave_i, 0, id);
            self.indice_insertar(&mut f, &unidades_ascii("$SII"), entrada_vista(&clave_i, &dato[..0x14]))?;
        }
        self.guardar(&mut f)
    }
}

/// El contenido de `$AttrDef`: una definición de 160 bytes por cada tipo de
/// atributo, y una entrada final en ceros.
fn definiciones_de_atributos() -> Vec<u8> {
    // (nombre, tipo, banderas, mínimo, máximo)
    const ES_INDEXABLE: u32 = 0x02;
    const DEBE_SER_RESIDENTE: u32 = 0x40;
    const PUEDE_SER_NO_RESIDENTE: u32 = 0x80;
    const SIN_LIMITE: u64 = u64::MAX;
    let tabla: [(&str, u32, u32, u64, u64); 15] = [
        ("$STANDARD_INFORMATION", 0x10, DEBE_SER_RESIDENTE, 0x30, 0x48),
        ("$ATTRIBUTE_LIST", 0x20, PUEDE_SER_NO_RESIDENTE, 0, SIN_LIMITE),
        ("$FILE_NAME", 0x30, ES_INDEXABLE | DEBE_SER_RESIDENTE, 0x44, 0x242),
        ("$OBJECT_ID", 0x40, 0, 0, 0x100),
        ("$SECURITY_DESCRIPTOR", 0x50, PUEDE_SER_NO_RESIDENTE, 0, SIN_LIMITE),
        ("$VOLUME_NAME", 0x60, DEBE_SER_RESIDENTE, 0x02, 0x100),
        ("$VOLUME_INFORMATION", 0x70, DEBE_SER_RESIDENTE, 0x0C, 0x0C),
        ("$DATA", 0x80, 0, 0, SIN_LIMITE),
        ("$INDEX_ROOT", 0x90, DEBE_SER_RESIDENTE, 0, SIN_LIMITE),
        ("$INDEX_ALLOCATION", 0xA0, PUEDE_SER_NO_RESIDENTE, 0, SIN_LIMITE),
        ("$BITMAP", 0xB0, PUEDE_SER_NO_RESIDENTE, 0, SIN_LIMITE),
        ("$REPARSE_POINT", 0xC0, PUEDE_SER_NO_RESIDENTE, 0, 0x4000),
        ("$EA_INFORMATION", 0xD0, DEBE_SER_RESIDENTE, 0x08, 0x08),
        ("$EA", 0xE0, 0, 0, 0x10000),
        ("$LOGGED_UTILITY_STREAM", 0x100, PUEDE_SER_NO_RESIDENTE, 0, 0x10000),
    ];
    let mut v = vec![0u8; 160 * (tabla.len() + 1)];
    for (i, (nombre, tipo, banderas, min, max)) in tabla.iter().enumerate() {
        let o = i * 160;
        for (k, c) in nombre.bytes().enumerate() {
            e16(&mut v, o + 2 * k, c as u16);
        }
        e32(&mut v, o + 128, *tipo);
        e32(&mut v, o + 136, 0);
        e32(&mut v, o + 140, *banderas);
        e64(&mut v, o + 144, *min);
        e64(&mut v, o + 152, *max);
    }
    v
}
