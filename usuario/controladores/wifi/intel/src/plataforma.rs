//! Lo que el fabricante del equipo le fija al wifi en su firmware: cuánto puede
//! emitir cada antena (SAR: WRDS y EWRD), cuánto cambia por región (WGDS y su mapa
//! de países, SGOM), cuánto ganan sus antenas (PPAG), qué promedia (TAS), qué
//! canales habilita (LARI, de las funciones de su `_DSM`) y cuánta corriente da
//! (SPLC).
//!
//! Cada tabla puede estar en una variable de UEFI o en un método del ACPI. Las de
//! UEFI solo valen si el equipo dice que están bajo llave: si no, cualquier
//! programa con permiso las cambia. Si una está pero no se entiende, se dice y
//! rige lo más bajo que el firmware acepta.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::Fallo;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::buses::concesion::{PciConFirmware, VariableEquipo};
use controlador::smbios::Equipo;
use intel_wifi::{Arma, en16, en32};

use crate::chip::Chip;
use crate::modelos::Radio;

/// De dónde salió una tabla, como lo escribe el firmware.
const DEL_ACPI: u8 = 1;
const DE_UEFI: u8 = 2;

/// El dominio del wifi en las tablas del ACPI.
const WIFI: u64 = 7;
/// `F21202BF-8F78-4DC6-A5B3-1F738E285ADE`, en el orden del ACPI.
const DSM: [u8; 16] = [0xbf, 0x02, 0x12, 0xf2, 0x78, 0x8f, 0xc6, 0x4d, 0xa5, 0xb3, 0x1f, 0x73, 0x8e, 0x28, 0x5a, 0xde];

/// Las funciones del `_DSM`; la 5 no existe.
mod funcion {
    pub const CUALES: usize = 0;
    pub const SRD: usize = 1;
    pub const INDONESIA: usize = 2;
    pub const G6: usize = 3;
    pub const REGULACION: usize = 4;
    pub const AX: usize = 6;
    pub const UNII4: usize = 7;
    pub const ACTIVAR: usize = 8;
    pub const CERRAR: usize = 9;
    pub const UMBRAL: usize = 10;
    pub const BE: usize = 12;
    pub const BN: usize = 13;
    pub const UNII9: usize = 14;
    pub const TOTAL: usize = 15;
}

/// Lo que se puede gastar como mínimo, en mW.
const GASTO_MIN: u32 = 150;
/// El freno de la serie 7000 según lo que el equipo le deja gastar, en mW y µs.
const FRENOS: [(u32, u32); 7] = [(1600, 0), (1300, 467), (900, 1900), (800, 2630), (700, 3720), (600, 5550), (500, 9350)];

const PAISES_TAS: usize = 16;
const ESTADOS_UNIDOS: u16 = 0x5553;
const CANADA: u16 = 0x4341;

/// Una tabla: no está, o está y no se entiende (por qué).
type Lectura<T> = Result<Option<T>, String>;

/// El límite de cada cadena en cada subbanda, en octavos de dBm. Las dos últimas
/// cadenas son las del segundo radio.
#[derive(Clone, Copy, Debug, Default)]
struct Perfil {
    rige: bool,
    cadenas: [[u8; 12]; 4],
}

#[derive(Clone, Debug)]
struct Sar {
    revision: u8,
    banderas: u32,
    /// El de siempre (WRDS) y los que el equipo elige según cómo se use (EWRD).
    perfiles: [Perfil; 4],
    /// Los mismos, para cuando no emite nadie más del equipo (WSSS y EWSS).
    solos: Option<[Perfil; 4]>,
}

#[derive(Clone, Debug)]
struct Regiones {
    revision: u8,
    fuente: u8,
    /// Por perfil y banda: el máximo y lo que se suma a cada cadena.
    perfiles: Vec<[[u8; 3]; 4]>,
}

#[derive(Clone, Debug)]
struct Antenas {
    revision: u8,
    fuente: u8,
    modos: u32,
    ganancia: [[i8; 12]; 2],
}

#[derive(Clone, Debug)]
struct Promedio {
    revision: u8,
    fuente: u8,
    seleccion: u32,
    paises: Vec<u16>,
}

#[derive(Clone, Copy, Debug)]
struct Funciones {
    revision: u8,
    fuente: u8,
    validas: u32,
    valor: [u32; funcion::TOTAL],
}

impl Funciones {
    fn dice(&self, n: usize) -> Option<u32> {
        (self.validas >> n & 1 == 1).then_some(self.valor[n])
    }
}

/// Un número suelto: su valor, de dónde y con qué revisión.
#[derive(Clone, Copy, Debug)]
struct Suelto {
    valor: u32,
    fuente: u8,
    revision: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Llave {
    #[default]
    SinSaber,
    Abierta,
    Puesta,
}

/// De dónde se leen las tablas y lo leído.
#[derive(Default)]
pub struct Plataforma {
    acpi: Option<Box<dyn AparatoAcpi>>,
    equipo: Equipo,
    variables: Vec<(String, VariableEquipo)>,
    llave: Llave,
    /// Ya se leyeron.
    leidas: bool,
    sar: Option<Sar>,
    regiones: Option<Regiones>,
    mapa: Option<Vec<u8>>,
    antenas: Option<Antenas>,
    promedio: Option<Promedio>,
    gasto: Option<u32>,
    funciones: Option<Funciones>,
    anchos_320: Option<Suelto>,
    agujeros: Option<Suelto>,
    /// Qué clase de punto de 6 GHz admite cada país, y lo mismo por encima.
    puntos: Option<(Vec<u8>, Vec<u8>)>,
    pub filtros: [u32; 4],
    /// Lo que está y no se entendió.
    ilegibles: Vec<String>,
}

impl Plataforma {
    /// Arma o desarma que su aparato de ACPI despierte al equipo. `None` si no trae
    /// `_PRW`: el de su puente lo arma el núcleo al ver la PME habilitada.
    pub fn despertar(&self, si: bool) -> Option<Result<(), Fallo>> {
        self.acpi.as_ref().filter(|a| a.tiene("_PRW")).map(|a| a.despertar(si))
    }

    /// Lo que entregó el servicio. Los fallos que ya trae se cuentan aparte.
    pub fn nueva(acpi: Option<Box<dyn AparatoAcpi>>, equipo: Equipo, variables: Vec<(String, VariableEquipo)>) -> Plataforma {
        Plataforma { acpi, equipo, variables, ..Plataforma::default() }
    }

    /// Separa la función de lo que el equipo dice de ella.
    pub fn separar(p: PciConFirmware) -> (Aparato, Plataforma, Vec<String>) {
        (p.aparato, Plataforma::nueva(p.acpi, p.equipo, p.variables), p.fallos)
    }

    // --- De dónde se lee ----------------------------------------------------------------

    /// Una variable de UEFI de al menos `minimo` bytes. Las que limitan (`segura`)
    /// valen solo bajo llave.
    fn variable(&self, nombre: &str, minimo: usize, segura: bool) -> Lectura<&[u8]> {
        if segura && self.llave != Llave::Puesta {
            return Ok(None);
        }
        match self.variables.iter().find(|(n, _)| n == nombre).map(|(_, v)| v) {
            None | Some(VariableEquipo::Falta) => Ok(None),
            Some(VariableEquipo::Fallo(f)) => Err(format!("{} en UEFI: {}", nombre, f)),
            Some(VariableEquipo::Datos(d)) if d.len() < minimo => Err(format!("{} en UEFI mide {} bytes y no {}", nombre, d.len(), minimo)),
            Some(VariableEquipo::Datos(d)) => Ok(Some(d)),
        }
    }

    /// El paquete del wifi en una tabla del ACPI: su revisión y sus números, si
    /// tiene uno de esos tamaños.
    fn paquete(&self, metodo: &str, tamanos: &[usize]) -> Lectura<(u8, Vec<u64>)> {
        let Some(a) = self.acpi.as_ref().filter(|a| a.tiene(metodo)) else { return Ok(None) };
        let v = a.evaluar(metodo, &[]).map_err(|f| format!("{} en el ACPI: {}", metodo, f))?;
        let Valor::Paquete(v) = v else { return Err(format!("{} en el ACPI no es un paquete", metodo)) };
        let Some(Valor::Entero(revision)) = v.first() else { return Err(format!("{} en el ACPI no dice su revisión", metodo)) };
        let revision = u8::try_from(*revision).map_err(|_| format!("{} en el ACPI es de la revisión {}", metodo, revision))?;
        let mut largos = Vec::new();
        for p in &v[1..] {
            let Valor::Paquete(p) = p else { continue };
            if p.first() != Some(&Valor::Entero(WIFI)) {
                continue;
            }
            if !tamanos.contains(&p.len()) {
                largos.push(p.len());
                continue;
            }
            let mut numeros = Vec::with_capacity(p.len());
            for x in p {
                let Valor::Entero(x) = x else { return Err(format!("{} en el ACPI trae algo que no es un número", metodo)) };
                numeros.push(*x);
            }
            return Ok(Some((revision, numeros)));
        }
        if largos.is_empty() { Ok(None) } else { Err(format!("{} en el ACPI (revisión {}) mide {:?}, que no se conoce", metodo, revision, largos)) }
    }

    /// La de UEFI si la hay; si no, la del ACPI. Anota la que está y no se entiende.
    fn elegir<T>(&mut self, uefi: Lectura<T>, acpi: Lectura<T>) -> Option<T> {
        let (de_uefi, mal) = match uefi {
            Ok(v) => (v, None),
            Err(f) => (None, Some(f)),
        };
        if de_uefi.is_some() {
            return de_uefi;
        }
        match acpi {
            Ok(Some(v)) => Some(v),
            Ok(None) => {
                self.ilegibles.extend(mal);
                None
            }
            Err(f) => {
                self.ilegibles.extend(mal);
                self.ilegibles.push(f);
                None
            }
        }
    }

    // --- Cada tabla -----------------------------------------------------------------------

    /// Lee todo una vez. Devuelve lo que hay que anotar.
    pub fn leer(&mut self) -> Vec<String> {
        if self.leidas {
            return Vec::new();
        }
        self.leidas = true;
        self.llave = self.leer_llave();
        self.sar = self.leer_sar();
        let r = (regiones_uefi(self.variable("UefiCnvWlanWGDS", 2, true)), self.regiones_acpi());
        self.regiones = self.elegir_o(r, "WGDS", Regiones { revision: 0, fuente: DEL_ACPI, perfiles: Vec::from([[[0; 3]; 4]; 3]) });
        if self.sar.is_none() {
            // Son correcciones de la otra: sola no dice nada.
            self.regiones = None;
        }
        let r = (antenas_uefi(self.variable("UefiCnvWlanPPAG", 5, true)), self.antenas_acpi());
        // Sin entenderla no se suma nada: es lo más bajo.
        self.antenas = self.elegir(r.0, r.1);
        let r = (promedio_uefi(self.variable("UefiCnvWlanWTAS", 38, true)), self.promedio_acpi());
        self.promedio = self.elegir(r.0, r.1);
        let r = (suelto_uefi(self.variable("UefiCnvWlanSPLC", 5, true), "SPLC", 0), self.suelto_acpi("SPLC"));
        self.gasto = self.elegir_o(r, "SPLC", Suelto { valor: GASTO_MIN, fuente: DEL_ACPI, revision: 0 }).map(|s| s.valor);
        let r = (funciones_uefi(self.variable("UefiCnvWlanGeneralCfg", 129, true)), self.funciones_acpi());
        let mut cerrado = Funciones { revision: 0, fuente: DEL_ACPI, validas: 1 << funcion::SRD, valor: [0; funcion::TOTAL] };
        cerrado.valor[funcion::SRD] = 2;
        self.funciones = self.elegir_o(r, "_DSM", cerrado);
        let r = (suelto_uefi(self.variable("UefiCnvWlanWBEM", 5, true), "WBEM", 0), self.suelto_acpi("WBEM"));
        self.anchos_320 = self.elegir(r.0, r.1).map(|s| Suelto { valor: s.valor & 3, ..s });
        self.agujeros = match suelto_uefi(self.variable("UefiCnvWlanPuncturing", 5, false), "Puncturing", 0) {
            Ok(v) => v,
            Err(f) => {
                self.ilegibles.push(f);
                None
            }
        };
        let r = (filtros_uefi(self.variable("WPFC", 17, true)), self.filtros_acpi());
        self.filtros = self.elegir(r.0, r.1).unwrap_or_default();
        self.leer_mapas();
        self.contar()
    }

    /// Como `elegir`; si está y no se entiende, vale `bajo`.
    fn elegir_o<T>(&mut self, r: (Lectura<T>, Lectura<T>), que: &str, bajo: T) -> Option<T> {
        let antes = self.ilegibles.len();
        let hallada = self.elegir(r.0, r.1);
        if hallada.is_none() && self.ilegibles.len() > antes {
            self.ilegibles.push(format!("{}: rige lo más bajo", que));
            return Some(bajo);
        }
        hallada
    }

    /// Si las variables de UEFI están bajo llave: lo dice una de ellas o el ACPI.
    fn leer_llave(&mut self) -> Llave {
        let como = |v: u64| match v {
            0 => Some(Llave::Abierta),
            1 | 2 => Some(Llave::Puesta),
            _ => None,
        };
        let uefi = match self.variable("UefiCnvCommonGLUI", 2, false) {
            Ok(Some(d)) if d[0] == 0 => como(u64::from(d[1])),
            _ => None,
        };
        if uefi == Some(Llave::Puesta) {
            return Llave::Puesta;
        }
        let acpi = match self.paquete("GLAI", &[2]) {
            Ok(Some((0, p))) => como(p[1]),
            _ => None,
        };
        acpi.or(uefi).unwrap_or_default()
    }

    fn leer_sar(&mut self) -> Option<Sar> {
        let r = (perfil_uefi(self.variable("UefiCnvWlanWRDS", 49, true), "WRDS"), self.perfil_acpi("WRDS"));
        let bajo = (0, 0, Perfil { rige: true, cadenas: [[0; 12]; 4] });
        let (revision, banderas, primero) = self.elegir_o(r, "SAR (WRDS)", bajo)?;
        let mut perfiles = [Perfil::default(); 4];
        perfiles[0] = primero;
        let r = (perfiles_uefi(self.variable("UefiCnvWlanEWRD", 141, true), "EWRD"), self.perfiles_acpi("EWRD"));
        if let Some((_, otros)) = self.elegir(r.0, r.1) {
            perfiles[1..].copy_from_slice(&otros);
        }
        let mut solos = None;
        // Estas llegaron con la revisión 2 y van con la misma que las otras.
        if revision >= 2 {
            let r = (perfil_uefi(self.variable("UefiCnvWlanWSSS", 49, true), "WSSS"), self.perfil_acpi("WSSS"));
            if let Some((r, _, p)) = self.elegir(r.0, r.1).filter(|p| p.0 == revision) {
                let mut s = [Perfil::default(); 4];
                s[0] = p;
                let q = (perfiles_uefi(self.variable("UefiCnvWlanEWSS", 141, true), "EWSS"), self.perfiles_acpi("EWSS"));
                if let Some((_, otros)) = self.elegir(q.0, q.1).filter(|p| p.0 == r) {
                    s[1..].copy_from_slice(&otros);
                }
                solos = Some(s);
            }
        }
        Some(Sar { revision, banderas, perfiles, solos })
    }

    fn perfil_acpi(&self, metodo: &str) -> Lectura<(u8, u32, Perfil)> {
        let Some((revision, p)) = self.paquete(metodo, &[12, 24, 46, 50])? else { return Ok(None) };
        let (cadenas, bandas) = forma_sar(metodo, revision, p.len() - 2)?;
        let modo = p[1] as u32;
        let mut perfil = Perfil { rige: modo & 1 == 1, ..Perfil::default() };
        poner_cadenas(metodo, &mut perfil.cadenas[..cadenas], &p[2..], bandas)?;
        Ok(Some((revision, modo >> 1, perfil)))
    }

    fn perfiles_acpi(&self, metodo: &str) -> Lectura<(u8, [Perfil; 3])> {
        let Some((revision, p)) = self.paquete(metodo, &[33, 69, 135, 147])? else { return Ok(None) };
        let (cadenas, bandas) = forma_sar(metodo, revision, (p.len() - 3) / 3)?;
        let cuantos = usize::try_from(p[2]).ok().filter(|n| *n < 4).ok_or_else(|| format!("{} en el ACPI dice traer {} perfiles", metodo, p[2]))?;
        let mut otros = [Perfil::default(); 3];
        // Primero las dos cadenas de cada perfil; las del segundo radio, después.
        let (por, mut en) = (2 * bandas, 3);
        for radio in 0..cadenas / 2 {
            for o in otros.iter_mut().take(cuantos) {
                o.rige = p[1] != 0;
                poner_cadenas(metodo, &mut o.cadenas[2 * radio..2 * radio + 2], p.get(en..en + por).unwrap_or(&[]), bandas)?;
                en += por;
            }
        }
        Ok(Some((revision, otros)))
    }

    fn regiones_acpi(&self) -> Lectura<Regiones> {
        // Con dos bandas, 3 perfiles; con tres, 3 fijos u 8; con cuatro, de 3 a 8.
        let mut tamanos = Vec::from([19usize, 28]);
        for n in 3..=8 {
            tamanos.push(2 + 9 * n);
            tamanos.push(2 + 12 * n);
        }
        let Some((revision, p)) = self.paquete("WGDS", &tamanos)? else { return Ok(None) };
        let bandas = match revision {
            0 | 1 => 2,
            2 | 3 => 3,
            4 => 4,
            _ => return Err(format!("WGDS en el ACPI es de la revisión {}, que no se conoce", revision)),
        };
        let (cuantos, en) = if revision >= 3 { (p[1] as usize, 2) } else { (3, 1) };
        if !(3..=8).contains(&cuantos) || p.len() != en + 3 * bandas * cuantos {
            return Err(format!("WGDS en el ACPI (revisión {}) mide {} y dice traer {} perfiles", revision, p.len(), cuantos));
        }
        let bytes = a_bytes("WGDS", &p[en..])?;
        Ok(Some(Regiones { revision, fuente: DEL_ACPI, perfiles: armar_regiones(&bytes, bandas) }))
    }

    fn antenas_acpi(&self) -> Lectura<Antenas> {
        let Some((revision, p)) = self.paquete("PPAG", &[12, 24, 26])? else { return Ok(None) };
        let bandas = (p.len() - 2) / 2;
        if !matches!((revision, bandas), (0, 5) | (1..=4, 11) | (5, 12)) {
            return Err(format!("PPAG en el ACPI es de la revisión {} con {} bandas, que no se conoce", revision, bandas));
        }
        let bytes: Vec<u8> = p[2..].iter().map(|v| *v as u8).collect();
        Ok(Some(armar_antenas(revision, DEL_ACPI, p[1] as u32, &bytes, bandas)))
    }

    fn promedio_acpi(&self) -> Lectura<Promedio> {
        let Some((revision, p)) = self.paquete("WTAS", &[3 + PAISES_TAS])? else { return Ok(None) };
        let cuantos = p[2] as usize;
        if revision > 2 || cuantos > PAISES_TAS {
            return Err(format!("WTAS en el ACPI es de la revisión {} con {} países", revision, cuantos));
        }
        let paises = p[3..3 + cuantos].iter().map(|v| *v as u16).collect();
        Ok(Some(Promedio { revision, fuente: DEL_ACPI, seleccion: p[1] as u32, paises }))
    }

    fn suelto_acpi(&self, metodo: &str) -> Lectura<Suelto> {
        match self.paquete(metodo, &[2])? {
            Some((0, p)) => Ok(Some(Suelto { valor: p[1] as u32, fuente: DEL_ACPI, revision: 0 })),
            Some((r, _)) => Err(format!("{} en el ACPI es de la revisión {}, que no se conoce", metodo, r)),
            None => Ok(None),
        }
    }

    fn filtros_acpi(&self) -> Lectura<[u32; 4]> {
        match self.paquete("WPFC", &[5])? {
            Some((0, p)) => Ok(Some([p[1] as u32, p[2] as u32, p[3] as u32, p[4] as u32])),
            Some((r, _)) => Err(format!("WPFC en el ACPI es de la revisión {}, que no se conoce", r)),
            None => Ok(None),
        }
    }

    fn funciones_acpi(&self) -> Lectura<Funciones> {
        let Some(a) = self.acpi.as_ref().filter(|a| a.tiene("_DSM")) else { return Ok(None) };
        let pedir = |n: usize| -> Result<u32, String> {
            match a.dsm(DSM, 0, n as u64, Valor::Paquete(Vec::new())).map_err(|f| format!("la función {} de _DSM: {}", n, f))? {
                Valor::Entero(v) => Ok(v as u32),
                // Así contesta uno que no conoce la pregunta.
                Valor::Nada => Ok(0),
                Valor::Bytes(b) => Ok(b.iter().take(4).enumerate().fold(0, |v, (i, x)| v | u32::from(*x) << (8 * i))),
                _ => Err(format!("la función {} de _DSM no contestó un número", n)),
            }
        };
        // Un `_DSM` de otra cosa contesta 0 o un búfer vacío.
        let cuales = pedir(funcion::CUALES)?;
        let mut f = Funciones { revision: 0, fuente: DEL_ACPI, validas: 1, valor: [0; funcion::TOTAL] };
        f.valor[funcion::CUALES] = cuales;
        if cuales & !1 == 0 {
            return Ok(None);
        }
        for n in (1..funcion::TOTAL).filter(|n| *n != 5 && cuales >> n & 1 == 1) {
            f.valor[n] = pedir(n)?;
            f.validas |= 1 << n;
        }
        Ok(Some(f))
    }

    /// Los mapas por país: solo vienen de UEFI. El de SAR elige entre los perfiles
    /// de región; uno que no hay vale por ninguno.
    fn leer_mapas(&mut self) {
        let mapa = |nombre: &str| -> Lectura<Vec<u8>> {
            match self.variable(nombre, 339, false)? {
                Some(d) if d[0] == 1 => Ok(Some(d[1..339].to_vec())),
                Some(d) => Err(format!("{} en UEFI es de la revisión {}, que no se conoce", nombre, d[0])),
                None => Ok(None),
            }
        };
        let (sar, bajos, altos) = (mapa("UefiCnvWlanSarGeoOffsetMapping"), mapa("CnvUefiWlanUATS"), mapa("CnvUefiWlanUNEB"));
        let mut tomar = |r: Lectura<Vec<u8>>| match r {
            Ok(v) => v,
            Err(f) => {
                self.ilegibles.push(f);
                None
            }
        };
        let (sar, bajos, altos) = (tomar(sar), tomar(bajos), tomar(altos));
        if let (Some(r), Some(mut m)) = (&self.regiones, sar) {
            let hay = r.perfiles.len() as u8;
            for b in &mut m {
                let (alto, bajo) = (*b >> 4, *b & 0xf);
                *b = if alto > hay { 0 } else { alto << 4 } | if bajo > hay { 0 } else { bajo };
            }
            self.mapa = Some(m);
        }
        if bajos.is_some() || altos.is_some() {
            let nada = || Vec::from([0u8; 338]);
            self.puntos = Some((bajos.unwrap_or_else(nada), altos.unwrap_or_else(nada)));
        }
    }

    /// La tabla de potencia reducida, sin su cabecera de 14 bytes.
    pub fn reducida(&self) -> Lectura<&[u8]> {
        Ok(self.variable("UefiCnvWlanReducedPower", 14, false)?.map(|d| &d[14..]))
    }

    // --- Para quien lo lee --------------------------------------------------------------------

    fn contar(&self) -> Vec<String> {
        let mut l = Vec::from([self.resumen()]);
        l.extend(self.ilegibles.iter().map(|f| format!("límites del equipo: {}", f)));
        l
    }

    /// Una línea con lo que fijó el fabricante.
    pub fn resumen(&self) -> String {
        let mut hay = Vec::new();
        if let Some(s) = &self.sar {
            let otros = s.perfiles[1..].iter().filter(|p| p.rige).count();
            hay.push(match (s.perfiles[0].rige, s.solos.is_some()) {
                (false, _) => String::from("SAR sin encender"),
                (true, solos) => format!("SAR ({}{})", if otros == 0 { String::from("un perfil") } else { format!("{} perfiles", otros + 1) }, if solos { ", con y sin otras radios" } else { "" }),
            });
        }
        if let Some(r) = &self.regiones {
            hay.push(format!("{} regiones{}", r.perfiles.len(), if self.mapa.is_some() { " con su mapa" } else { "" }));
        }
        if self.antenas.is_some() {
            hay.push(String::from("ganancia de antenas"));
        }
        if self.promedio.is_some() {
            hay.push(String::from("SAR promediado"));
        }
        if let Some(g) = self.gasto {
            hay.push(format!("{} mW", g));
        }
        if self.funciones.is_some() {
            hay.push(String::from("canales por país"));
        }
        if hay.is_empty() { String::from("el equipo no fija límites para el wifi") } else { format!("límites del equipo: {}", hay.join(", ")) }
    }

    /// Lo que puede gastar, si el equipo dice algo que valga: cabe entre lo mínimo
    /// y lo del chip.
    pub fn presupuesto(&self, del_chip: u32) -> u32 {
        match self.gasto {
            Some(g) if (GASTO_MIN..=del_chip).contains(&g) => g,
            _ => del_chip,
        }
    }

    /// El freno mínimo de un 7265 o un 3165, en µs, para no pasarse de lo que el
    /// equipo le da.
    pub fn freno(&self) -> u32 {
        match self.gasto {
            None | Some(0) => 0,
            Some(g) => FRENOS.iter().find(|(mw, _)| g >= *mw).map_or(9350, |(_, f)| *f),
        }
    }

    /// El fabricante del equipo está entre los que Intel admite para una función.
    fn admitido(&self, contienen: &[&str], google: &[&str]) -> bool {
        let (quien, placa) = (&self.equipo.fabricante, &self.equipo.placa_fabricante);
        quien == "Samsung" || contienen.iter().any(|c| quien.contains(c)) || quien.contains("Google") && google.iter().any(|c| placa.contains(c))
    }

    fn admite_antenas(&self) -> bool {
        self.admitido(
            &["HP", "SAMSUNG ELECTRONICS CO., LTD", "Microsoft Corporation", "ASUSTeK COMPUTER INC.", "ASUS", "Dell Inc.", "Alienware", "Razer", "HONOR", "WIKO", "XIAOMI"],
            &["HP", "ASUSTek COMPUTER INC.", "SAMSUNG ELECTRONICS CO., LTD"],
        )
    }

    fn admite_promedio(&self) -> bool {
        self.admitido(
            &[
                "HP",
                "SAMSUNG ELECTRONICS CO., LTD",
                "LENOVO",
                "Dell Inc.",
                "Alienware",
                "Microsoft Corporation",
                "Acer",
                "ASUSTeK COMPUTER INC.",
                "ASUS",
                "Micro-Star International Co., Ltd.",
                "HONOR",
            ],
            &["HP", "ASUS"],
        )
    }
}

// --- Las formas ------------------------------------------------------------------------------

/// Cadenas y subbandas de una tabla de SAR por su revisión; `cuantos` es lo que
/// trae cada perfil.
fn forma_sar(que: &str, revision: u8, cuantos: usize) -> Result<(usize, usize), String> {
    let (cadenas, bandas) = match revision {
        0 => (2, 5),
        1 => (2, 11),
        2 => (4, 11),
        3 => (4, 12),
        _ => return Err(format!("{} es de la revisión {}, que no se conoce", que, revision)),
    };
    if cadenas * bandas != cuantos {
        return Err(format!("{} (revisión {}) trae {} límites por perfil y no {}", que, revision, cuantos, cadenas * bandas));
    }
    Ok((cadenas, bandas))
}

fn a_bytes(que: &str, v: &[u64]) -> Result<Vec<u8>, String> {
    v.iter().map(|x| u8::try_from(*x).map_err(|_| format!("{} en el ACPI trae {}, que no cabe en un límite", que, x))).collect()
}

fn poner_cadenas(que: &str, cadenas: &mut [[u8; 12]], v: &[u64], bandas: usize) -> Result<(), String> {
    let bytes = a_bytes(que, v)?;
    for (c, trozo) in cadenas.iter_mut().zip(bytes.chunks_exact(bandas)) {
        c[..bandas].copy_from_slice(trozo);
    }
    Ok(())
}

fn armar_regiones(bytes: &[u8], bandas: usize) -> Vec<[[u8; 3]; 4]> {
    bytes
        .chunks_exact(3 * bandas)
        .map(|p| {
            let mut uno = [[0u8; 3]; 4];
            for (b, sale) in uno.iter_mut().enumerate() {
                // Las bandas que no trae se limitan como la de 5 GHz.
                let de = if b < bandas { b } else { 1 };
                sale.copy_from_slice(&p[3 * de..3 * de + 3]);
            }
            uno
        })
        .collect()
}

fn armar_antenas(revision: u8, fuente: u8, modos: u32, bytes: &[u8], bandas: usize) -> Antenas {
    let modos = match revision {
        4.. => modos,
        3 => modos & 0x7ff,
        _ => modos & 3,
    };
    let mut ganancia = [[0i8; 12]; 2];
    for (g, trozo) in ganancia.iter_mut().zip(bytes.chunks_exact(bandas)) {
        for (x, b) in g.iter_mut().zip(trozo) {
            *x = *b as i8;
        }
    }
    Antenas { revision, fuente, modos, ganancia }
}

fn bandas_uefi(que: &str, d: &[u8], cabeza: usize, perfiles: usize) -> Result<usize, String> {
    let bandas = match d[0] {
        2 => 11,
        3 => 12,
        r => return Err(format!("{} en UEFI es de la revisión {}, que no se conoce", que, r)),
    };
    if d.len() != cabeza + 4 * bandas * perfiles {
        return Err(format!("{} en UEFI (revisión {}) mide {} bytes y no {}", que, d[0], d.len(), cabeza + 4 * bandas * perfiles));
    }
    Ok(bandas)
}

fn perfil_de(bytes: &[u8], bandas: usize, rige: bool) -> Perfil {
    let mut p = Perfil { rige, ..Perfil::default() };
    for (c, trozo) in p.cadenas.iter_mut().zip(bytes.chunks_exact(bandas)) {
        c[..bandas].copy_from_slice(trozo);
    }
    p
}

/// WRDS y WSSS: revisión, modo y un perfil de cuatro cadenas.
fn perfil_uefi(d: Lectura<&[u8]>, que: &str) -> Lectura<(u8, u32, Perfil)> {
    let Some(d) = d? else { return Ok(None) };
    let bandas = bandas_uefi(que, d, 5, 1)?;
    Ok(Some((d[0], 0, perfil_de(&d[5..], bandas, en32(d, 1) & 1 == 1))))
}

/// EWRD y EWSS: además, cuántos perfiles valen de los tres que trae.
fn perfiles_uefi(d: Lectura<&[u8]>, que: &str) -> Lectura<(u8, [Perfil; 3])> {
    let Some(d) = d? else { return Ok(None) };
    let bandas = bandas_uefi(que, d, 9, 3)?;
    let cuantos = en32(d, 5) as usize;
    if cuantos >= 4 {
        return Err(format!("{} en UEFI dice traer {} perfiles", que, cuantos));
    }
    let mut otros = [Perfil::default(); 3];
    for (o, trozo) in otros.iter_mut().zip(d[9..].chunks_exact(4 * bandas)).take(cuantos) {
        *o = perfil_de(trozo, bandas, en32(d, 1) & 1 == 1);
    }
    Ok(Some((d[0], otros)))
}

fn regiones_uefi(d: Lectura<&[u8]>) -> Lectura<Regiones> {
    let Some(d) = d? else { return Ok(None) };
    let bandas = match d[0] {
        3 => 3,
        4 => 4,
        r => return Err(format!("WGDS en UEFI es de la revisión {}, que no se conoce", r)),
    };
    let cuantos = usize::from(d[1]);
    if d.len() != 2 + 8 * 3 * bandas || !(3..=8).contains(&cuantos) {
        return Err(format!("WGDS en UEFI mide {} bytes y dice traer {} perfiles", d.len(), cuantos));
    }
    let mut perfiles = armar_regiones(&d[2..], bandas);
    perfiles.truncate(cuantos);
    Ok(Some(Regiones { revision: d[0], fuente: DE_UEFI, perfiles }))
}

fn antenas_uefi(d: Lectura<&[u8]>) -> Lectura<Antenas> {
    let Some(d) = d? else { return Ok(None) };
    let bandas = match d[0] {
        1..=4 => 11,
        5 => 12,
        r => return Err(format!("PPAG en UEFI es de la revisión {}, que no se conoce", r)),
    };
    let Some(v) = d.get(5..5 + 2 * bandas) else {
        return Err(format!("PPAG en UEFI (revisión {}) mide {} bytes", d[0], d.len()));
    };
    Ok(Some(armar_antenas(d[0], DE_UEFI, en32(d, 1), v, bandas)))
}

fn promedio_uefi(d: Lectura<&[u8]>) -> Lectura<Promedio> {
    let Some(d) = d? else { return Ok(None) };
    let cuantos = usize::from(d[5]);
    if !matches!(d[0], 1 | 2) || cuantos > PAISES_TAS {
        return Err(format!("WTAS en UEFI es de la revisión {} con {} países", d[0], cuantos));
    }
    let paises = (0..cuantos).map(|n| en16(d, 6 + 2 * n)).collect();
    Ok(Some(Promedio { revision: d[0], fuente: DE_UEFI, seleccion: en32(d, 1), paises }))
}

fn suelto_uefi(d: Lectura<&[u8]>, que: &str, revision: u8) -> Lectura<Suelto> {
    match d? {
        Some(d) if d[0] == revision => Ok(Some(Suelto { valor: en32(d, 1), fuente: DE_UEFI, revision })),
        Some(d) => Err(format!("{} en UEFI es de la revisión {}, que no se conoce", que, d[0])),
        None => Ok(None),
    }
}

fn filtros_uefi(d: Lectura<&[u8]>) -> Lectura<[u32; 4]> {
    match d? {
        Some(d) if d[0] == 0 => Ok(Some([en32(d, 1), en32(d, 5), en32(d, 9), en32(d, 13)])),
        Some(d) => Err(format!("WPFC en UEFI es de la revisión {}, que no se conoce", d[0])),
        None => Ok(None),
    }
}

fn funciones_uefi(d: Lectura<&[u8]>) -> Lectura<Funciones> {
    let Some(d) = d? else { return Ok(None) };
    let cuales = en32(d, 1);
    if d[0] != 4 || cuales == 0 {
        return Err(format!("GeneralCfg en UEFI es de la revisión {} con las funciones {:#x}", d[0], cuales));
    }
    let mut f = Funciones { revision: 4, fuente: DE_UEFI, validas: (cuales | 1) & ((1 << funcion::TOTAL) - 1) & !(1 << 5), valor: [0; funcion::TOTAL] };
    for (n, v) in f.valor.iter_mut().enumerate() {
        *v = en32(d, 1 + 4 * n);
    }
    Ok(Some(f))
}

// --- Al firmware -------------------------------------------------------------------------------

impl Chip {
    /// Manda los límites del equipo. Va después del país: varios dependen de él.
    pub fn limitar(&mut self) -> Result<(), Fallo> {
        self.mandar_antenas().map_err(|f| f.en("la ganancia de las antenas (PPAG)"))?;
        self.mandar_sar().map_err(|f| f.en("los límites de cada antena (SAR)"))?;
        if let Some(m) = self.plataforma.mapa.clone()
            && (self.siete() || self.v(0x0c, 0x04, 0) == 2)
        {
            self.orden(0x0c, 0x04, Arma::nueva().bytes(&m).h(0)).map_err(|f| f.en("el mapa de regiones (SGOM)"))?;
        }
        self.mandar_promedio().map_err(|f| f.en("el SAR promediado (TAS)"))?;
        if let Some((bajos, altos)) = self.plataforma.puntos.clone().filter(|_| self.siete()) {
            let mut a = Arma::nueva();
            a.bytes(&bajos);
            // La versión 1 no tiene el de los canales de arriba.
            if self.v(0x0c, 0x05, 2) >= 2 {
                a.bytes(&altos);
            } else {
                a.h(0);
            }
            self.orden(0x0c, 0x05, &a).map_err(|f| f.en("qué puntos de 6 GHz admite cada país"))?;
        }
        Ok(())
    }

    /// `REDUCE_TX_POWER` con el límite de cada cadena y subbanda. Rige el primer
    /// perfil: ninguna vía conocida del equipo dice cuándo tocan los demás (I-093).
    fn mandar_sar(&mut self) -> Result<(), Fallo> {
        let Some(sar) = self.plataforma.sar.clone() else { return Ok(()) };
        if !sar.perfiles[0].rige {
            return Ok(());
        }
        self.mandar_cadenas(2, &sar.perfiles[0], sar.banderas)?;
        if self.v(0, 0x9f, 3) >= 12
            && let Some(p) = sar.solos.as_ref().map(|s| s[0]).filter(|p| p.rige)
        {
            self.mandar_cadenas(8, &p, sar.banderas)?;
        }
        self.mandar_regiones().map_err(|f| f.en("por región (WGDS)"))
    }

    fn mandar_cadenas(&mut self, modo: u32, p: &Perfil, banderas: u32) -> Result<(), Fallo> {
        let version = self.v(0, 0x9f, 3);
        let mut a = Arma::nueva();
        // Modo, enlace y límite general; hasta la 8, además uno por banda.
        a.w(modo).w(0).h(0);
        if version < 9 {
            a.ceros(6);
        }
        let (tablas, bandas) = match version {
            11.. => (2, 12),
            10 | 8 => (2, 11),
            9 => {
                a.h(0);
                (1, 5)
            }
            _ => (1, 5),
        };
        // La segunda tabla es para cuando emite también el otro radio.
        for _ in 0..tablas {
            for c in &p.cadenas[..2] {
                for b in &c[..bandas] {
                    a.h(u16::from(*b));
                }
            }
        }
        match version {
            10.. => a.ceros(2).w(0).w(banderas),
            9 => a.ceros(4).w(0),
            8 => a.ceros(4).w(0).w(banderas).w(0),
            _ if self.u.api(45) => a.ceros(8),
            _ if self.u.capa(84) => a.ceros(4),
            _ => &mut a,
        };
        self.orden(0, 0x9f, &a).map(drop)
    }

    /// `PER_CHAIN_LIMIT_OFFSET`: cuánto se corrige el límite en cada región.
    fn mandar_regiones(&mut self) -> Result<(), Fallo> {
        let Some(r) = self.plataforma.regiones.clone() else { return Ok(()) };
        let api = self.u.api_mayor;
        let admite = api >= 38 || api == 17 && self.t.id.revision & 0x000f_fff0 != 0x160 || api == 29 && self.t.id.revision & 0x000f_fff0 == 0x210;
        if !admite {
            self.diario.avisar("este firmware no admite los límites por región del equipo");
            return Ok(());
        }
        let version = if self.siete() { 6 } else { self.v(4, 0x05, 0) };
        let (perfiles, bandas) = match version {
            6 => (8, 4),
            5 => (8, 3),
            4 => (8, 2),
            3 => (3, 3),
            _ => (3, 2),
        };
        let mut a = Arma::nueva();
        a.w(0);
        for p in 0..perfiles {
            let uno = r.perfiles.get(p).copied().unwrap_or_default();
            for b in &uno[..bandas] {
                a.h(u16::from(b[0])).b(b[1]).b(b[2]);
            }
        }
        if version == 6 {
            a.b(r.fuente).b(r.revision).h(0);
        } else if version >= 3 || self.u.api(55) {
            // La revisión 1 es la de Corea del Sur.
            a.w(u32::from(r.revision == 1));
        }
        self.orden(4, 0x05, &a).map(drop)
    }

    /// `PER_PLATFORM_ANT_GAIN`: solo en los equipos que Intel admite.
    fn mandar_antenas(&mut self) -> Result<(), Fallo> {
        let Some(g) = self.plataforma.antenas.clone() else { return Ok(()) };
        if !self.plataforma.admite_antenas() {
            self.diario.anotar("la ganancia de antenas del equipo no se aplica: su fabricante no está entre los que Intel admite");
            return Ok(());
        }
        // Los de radio Jf dicen que saben y no saben.
        if self.m.radio == Radio::Jf || !self.siete() && !self.u.capa(52) {
            return Ok(());
        }
        let version = self.v(4, 0x07, if self.siete() { 8 } else { 1 });
        let (primero, bandas, cola) = match version {
            1 => (g.modos & if self.u.capa(112) { 3 } else { 1 }, 5, 2),
            5 => (g.modos & 0x27, 11, 2),
            7 => (u32::from(g.fuente) | u32::from(g.revision) << 8, 11, 2),
            8 => (u32::from(g.fuente) | u32::from(g.revision) << 8, 12, 0),
            _ => {
                self.diario.avisar(format!("la orden de ganancia de antenas es de la versión {}, que no se conoce: no se suma nada", version));
                return Ok(());
            }
        };
        if version <= 3 && g.modos == 0 {
            return Ok(());
        }
        if self.siete() && self.u.revision_equipo(4, 0x07, g.fuente == DE_UEFI, 5) < g.revision {
            self.diario.avisar(format!("este firmware no admite la revisión {} de la ganancia de antenas del equipo: no se suma nada", g.revision));
            return Ok(());
        }
        let cabe = |b: usize, v: i8| (-16..=if b == 0 { 24 } else { 40 }).contains(&v);
        if version <= 3 && g.ganancia.iter().any(|c| c[..bandas].iter().enumerate().any(|(b, v)| !cabe(b, *v))) {
            self.diario.avisar("la ganancia de antenas del equipo se sale de lo que el firmware acepta: no se suma nada");
            return Ok(());
        }
        let mut a = Arma::nueva();
        a.w(primero);
        if version >= 7 {
            a.w(g.modos);
        }
        for c in &g.ganancia {
            for v in &c[..bandas] {
                a.b(*v as u8);
            }
        }
        a.ceros(cola);
        self.orden(4, 0x07, &a).map(drop)
    }

    /// `TAS_CONFIG`: medir la potencia promediada en el tiempo.
    fn mandar_promedio(&mut self) -> Result<(), Fallo> {
        let Some(mut t) = self.plataforma.promedio.clone() else { return Ok(()) };
        if !self.u.capa(53) {
            return Ok(());
        }
        let version = self.v(0x0c, 0x03, if self.siete() { 5 } else { 0 });
        if t.seleccion & 1 == 0 && version < 5 {
            return Ok(());
        }
        if !self.plataforma.admite_promedio() {
            // En estos dos países hace falta el permiso del fabricante.
            for p in [ESTADOS_UNIDOS, CANADA] {
                if !t.paises.contains(&p) {
                    if t.paises.len() == PAISES_TAS {
                        self.diario.avisar("el SAR promediado del equipo no se aplica: no queda lugar para excluir los países donde hace falta permiso");
                        return Ok(());
                    }
                    t.paises.push(p);
                }
            }
        }
        let mut a = Arma::nueva();
        let paises = (0..PAISES_TAS).map(|n| t.paises.get(n).copied().unwrap_or(0));
        if version >= 5 {
            a.h(t.paises.len() as u16);
            for p in paises {
                a.h(p);
            }
            a.h(0).b(t.fuente).b(t.revision).h(0).w(t.seleccion);
        } else {
            a.w(t.paises.len() as u32);
            for p in paises {
                a.w(u32::from(p));
            }
            let bit = |n: u32, desde: u8| u8::from(t.revision >= desde && t.seleccion >> n & 1 == 1);
            match version {
                4 => a.b(bit(1, 1)).b(bit(2, 1)).b(bit(16, 1)).b(if self.u.capa(124) { bit(15, 2) } else { 0 }),
                3 => a.h(u16::from(bit(1, 1))).h(u16::from(bit(2, 1))),
                2 => &mut a,
                _ => return Ok(()),
            };
        }
        self.orden(0x0c, 0x03, &a).map(drop)
    }

    /// `LARI_CONFIG_CHANGE`: qué canales abre o cierra el fabricante, según sus
    /// permisos. Va antes de pedir el país.
    pub fn mandar_permisos(&mut self) -> Result<(), Fallo> {
        if self.u.api_mayor < 26 {
            return Ok(());
        }
        let p = &self.plataforma;
        let siete = self.siete();
        let dice = |n: usize| p.funciones.as_ref().and_then(|f| f.dice(n));
        let (fuente, revision) = p.funciones.as_ref().map_or((0, 0), |f| (f.fuente, f.revision));
        if !siete
            && self.v(0x0c, 0x08, 0) == 1
            && let Some(v) = dice(funcion::REGULACION)
        {
            let mut a = Arma::nueva();
            a.b(fuente).b(revision).h(0).w(v).ceros(40);
            self.t.orden(0x0c, 0x08, &a.0).map_err(|f| f.en("los permisos de 6 GHz del equipo"))?;
        }
        let version = self.v(0x0c, 0x01, if siete { 0 } else { 1 });
        let p = &self.plataforma;
        let dice = |n: usize| p.funciones.as_ref().and_then(|f| f.dice(n));
        // Sin esto el firmware solo entiende los bits que ya se conocían.
        let crudo = siete || self.u.capa(129);
        let con = |n: usize, bits: u32| dice(n).unwrap_or(0) & if crudo { u32::MAX } else { bits };
        let mut general = 0;
        if matches!(self.m.radio, Radio::Hr | Radio::Jf) && dice(funcion::INDONESIA) == Some(1) {
            general |= 1 << 3;
        }
        general |= match dice(funcion::SRD) {
            Some(1) => 1 << 1,
            Some(2) => 1 << 2,
            _ => 0,
        };
        if !siete && self.u.capa(117) && dice(funcion::REGULACION).is_none_or(|v| v & 1 << 2 != 0) {
            general |= 1 << 7;
        }
        let unii4 = con(funcion::UNII4, if version < 12 && !self.u.capa(123) { 0x0f } else { 0x3f });
        let activar = con(funcion::ACTIVAR, if version >= 12 || self.u.capa(96) { 0x7f } else { 0x1f } & if version < 8 { !(1 << 4) } else { u32::MAX });
        let ancho = p.anchos_320;
        let agujeros = p.agujeros;
        let mut valores = Vec::from([
            general,
            dice(funcion::G6).unwrap_or(0),
            con(funcion::AX, 0xf),
            unii4,
            activar,
            con(funcion::CERRAR, 0x7ff),
            con(funcion::UMBRAL, 0x7f_fff0),
            ancho.map_or(0, |a| a.valor),
            dice(funcion::BE).unwrap_or(0),
        ]);
        if siete {
            let cabeza = |s: Option<Suelto>| s.map_or(0, |s| u32::from(s.fuente) | u32::from(s.revision) << 8);
            valores.extend([
                dice(funcion::BN).unwrap_or(0),
                dice(funcion::UNII9).unwrap_or(0),
                u32::from(fuente) | u32::from(revision) << 8,
                dice(funcion::REGULACION).unwrap_or(0),
                cabeza(agujeros),
                agujeros.map_or(0, |a| a.valor),
                cabeza(ancho),
            ]);
            valores.extend([0; 10]);
            valores.push(dice(funcion::CUALES).unwrap_or(0));
        }
        if valores.iter().all(|v| *v == 0) {
            return Ok(());
        }
        let cuantos = match (siete, version) {
            (true, 15) => 27,
            (true, 14) => 26,
            (true, _) => {
                self.diario.avisar(format!("la orden de permisos del equipo es de la versión {}, que no se conoce: quedan los de fábrica", version));
                return Ok(());
            }
            (false, 12) => 9,
            (false, 8) => 7,
            (false, 6) => 6,
            _ => 1,
        };
        let mut a = Arma::nueva();
        for v in &valores[..cuantos] {
            a.w(*v);
        }
        self.orden(0x0c, 0x01, &a).map_err(|f| f.en("los permisos del equipo (LARI)")).map(drop)
    }
}
