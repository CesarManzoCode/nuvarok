//! Lo que el firmware del equipo dice de sus tarjetas Wi-Fi fuera del ACPI: las
//! variables de UEFI con que el fabricante fija sus límites de potencia, y qué
//! equipo es.
//!
//! El servicio no tiene el recurso de las variables de UEFI, que permite leer y
//! escribir todas. Quien lo lanza lee solo las de `VARIABLES` (`reunir`) y se las
//! pasa como un archivo más de su mensaje inicial, `ARCHIVO`. Si la tarjeta se
//! conecta con el equipo en marcha, el servicio se lo pide entonces a `sistema` por
//! el canal que este le dio (`atender`).

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use administrador::EntradaAparato;
use controlador::buses::concesion::VariableEquipo;
use controlador::del_equipo as comun;
use controlador::fallo::{Con, Fallo};
use controlador::smbios::Equipo;
use nv::interfaz::{GuidEfi, PLAZO_INFINITO, TipoObjeto, TipoRecurso};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, Memoria, Recurso};
use biblioteca as nv;

/// Con qué nombre va en el mensaje inicial (`papel::PROGRAMA`).
pub const ARCHIVO: &str = "wifi-del-equipo";
/// Cuánto se espera a que `sistema` las lea.
const PLAZO_LECTOR: Duracion = Duracion::desde_s(10);

const INTEL: u16 = 0x8086;
/// Las del wifi de Intel, y la que dice si esas están bajo llave.
const DE_INTEL: GuidEfi = GuidEfi::nuevo(0x92da_af2f, 0xc02b, 0x455b, [0xb2, 0xec, 0xf5, 0xa3, 0x59, 0x4f, 0x4a, 0xea]);
const LLAVE_INTEL: GuidEfi = GuidEfi::nuevo(0x6c5b_ed75, 0x0ee8, 0x4d45, [0x98, 0x0b, 0x4d, 0x81, 0x31, 0xba, 0x84, 0xb5]);

const VARIABLES: [(&str, &GuidEfi); 18] = [
    ("UefiCnvCommonGLUI", &LLAVE_INTEL),
    ("UefiCnvWlanWRDS", &DE_INTEL),
    ("UefiCnvWlanEWRD", &DE_INTEL),
    ("UefiCnvWlanWSSS", &DE_INTEL),
    ("UefiCnvWlanEWSS", &DE_INTEL),
    ("UefiCnvWlanWGDS", &DE_INTEL),
    ("UefiCnvWlanPPAG", &DE_INTEL),
    ("UefiCnvWlanWTAS", &DE_INTEL),
    ("UefiCnvWlanSPLC", &DE_INTEL),
    ("UefiCnvWlanWRDD", &DE_INTEL),
    ("UefiCnvWlanGeneralCfg", &DE_INTEL),
    ("UefiCnvWlanWBEM", &DE_INTEL),
    ("UefiCnvWlanPuncturing", &DE_INTEL),
    ("UefiCnvWlanSarGeoOffsetMapping", &DE_INTEL),
    ("CnvUefiWlanUATS", &DE_INTEL),
    ("CnvUefiWlanUNEB", &DE_INTEL),
    ("WPFC", &DE_INTEL),
    ("UefiCnvWlanReducedPower", &DE_INTEL),
];

/// Si en la lista hay una tarjeta cuyo fabricante usa estas variables: en las
/// demás máquinas no se piden variables al firmware.
pub fn hace_falta(lista: &[EntradaAparato]) -> bool {
    lista.iter().any(|e| e.fabricante == INTEL && (e.clase, e.subclase) == (0x02, 0x80))
}

/// Lee qué equipo es y, si `con_variables` (`hace_falta`), lo que hay de
/// `VARIABLES` (`controlador::del_equipo`). El equipo se lee siempre: con su
/// nombre se eligen archivos de firmware.
pub fn reunir(efi: Result<Recurso, Error>, acpi: Result<Recurso, Error>, con_variables: bool) -> Result<Memoria, Error> {
    let pedidas: &[(&str, &GuidEfi)] = if con_variables { &VARIABLES } else { &[] };
    let variables: Vec<(&str, GuidEfi)> = pedidas.iter().map(|&(n, g)| (n, *g)).collect();
    comun::reunir(efi, acpi, &variables, &[])
}

/// Contesta con lo de `reunir` a cada pedido que llegue por `canal`, hasta que el
/// servicio lo suelte. Es de quien tiene el recurso raíz y corre en su propio hilo.
pub fn atender(canal: &Canal, raiz: &Recurso) -> Error {
    loop {
        let p = match canal.esperar_peticion(PLAZO_INFINITO) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let con_variables = p.datos.first() == Some(&1);
        let hecho = match reunir(raiz.derivar(TipoRecurso::VariablesEfi), raiz.derivar(TipoRecurso::Acpi), con_variables) {
            Ok(m) => canal.responder_con_manijas(p.id, &0u32.to_le_bytes(), vec![m.en_manija()]).map_err(|f| f.error),
            Err(e) => canal.responder(p.id, &(-(e as i32)).to_le_bytes()),
        };
        if let Err(e) = hecho {
            return e;
        }
    }
}

/// De dónde saca el servicio lo del equipo: lo que le dieron al lanzarlo o, si
/// entonces no hacía falta, lo que conteste `sistema` la primera vez.
pub struct Fuente {
    dicho: Mutex<Option<DelEquipo>>,
    lector: Mutex<Option<Canal>>,
}

impl Fuente {
    pub fn nueva(m: Option<&Memoria>) -> Fuente {
        Fuente { dicho: Mutex::new(m.map(DelEquipo::leer)), lector: Mutex::new(None) }
    }

    pub fn poner_lector(&self, canal: Canal) {
        let viejo = self.lector.tomar().replace(canal);
        drop(viejo);
    }

    /// Lo del equipo para la tarjeta `e`. Puede esperar al firmware: solo desde el
    /// hilo donde arranca su módulo.
    pub fn para(&self, e: &EntradaAparato) -> DelEquipo {
        let con_variables = hace_falta(core::slice::from_ref(e));
        let mut dicho = self.dicho.tomar();
        // Lo ya reunido sirve, salvo que a esta tarjeta le falten las variables.
        if let Some(d) = &*dicho
            && (!con_variables || !d.variables.is_empty())
        {
            return d.clone();
        }
        match self.pedir(con_variables) {
            Ok(m) => dicho.insert(DelEquipo::leer(&m)).clone(),
            // No se guarda: la próxima tarjeta lo vuelve a pedir.
            Err(f) => {
                let mut d = dicho.clone().unwrap_or_default();
                d.fallos.push(format!("lo que el equipo dice del Wi-Fi: {}", f));
                d
            }
        }
    }

    fn pedir(&self, con_variables: bool) -> Result<Memoria, Fallo> {
        let lector = self.lector.tomar();
        let canal = lector.as_ref().ok_or_else(|| Fallo::protocolo("no se leyeron al arrancar y `sistema` todavía no dio por dónde pedirlas"))?;
        let r = canal.llamar(&[u8::from(con_variables)], plazo_en(PLAZO_LECTOR)).con("pedírselas a `sistema`")?;
        let codigo = r.datos.first_chunk::<4>().map_or(-(Error::FormatoInvalido as i32), |b| i32::from_le_bytes(*b));
        if codigo != 0 {
            return Err(Error::desde_codigo(i64::from(codigo)).unwrap_or(Error::FormatoInvalido)).con("`sistema` no pudo reunirlas");
        }
        match r.manijas.into_iter().next() {
            Some(m) if m.tipo == Some(TipoObjeto::Memoria) => Ok(Memoria::desde_manija(m.manija)),
            _ => Err(Fallo::protocolo("`sistema` contestó sin ellas")),
        }
    }
}

/// Lo que reunió quien lanzó el servicio.
#[derive(Clone, Debug, Default)]
pub struct DelEquipo {
    pub equipo: Equipo,
    pub variables: Vec<(String, VariableEquipo)>,
    pub fallos: Vec<String>,
}

impl DelEquipo {
    pub fn leer(m: &Memoria) -> DelEquipo {
        DelEquipo::entender(m).unwrap_or_else(|f| DelEquipo { fallos: vec![format!("las variables de UEFI: {}", f)], ..DelEquipo::default() })
    }

    fn entender(m: &Memoria) -> Result<DelEquipo, Fallo> {
        let l = comun::Leido::de_bytes(&comun::abrir(m)?).con("están mal formadas")?;
        // Los módulos de Wi-Fi reciben el fabricante, el producto y quién hizo la
        // placa.
        let equipo = Equipo {
            fabricante: l.equipo.fabricante,
            placa_fabricante: l.equipo.placa_fabricante,
            producto: l.equipo.producto,
            ..Equipo::default()
        };
        let variables = l.variables.into_iter().map(|v| (v.nombre, v.valor)).collect();
        Ok(DelEquipo { equipo, variables, fallos: l.fallos })
    }
}
