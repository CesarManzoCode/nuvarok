//! Arrastrar archivos del anfitrión a la ventana: el protocolo de la versión 4
//! (`dnd.transport`), como destino de lo que se arrastra. Los archivos llegan
//! después por el servidor HGFS. Los datos, en I-084.

use alloc::vec::Vec;

use controlador::familias::integracion::Suceso;

use crate::hgfs_servidor::Servidor;

const CABECERA: usize = 56;
/// Lo que cabe de carga en un paquete (65436 menos la cabecera).
const MAX_EN_PAQUETE: usize = 65436 - CABECERA;
/// Lo que mide como mucho el binario de un mensaje.
const MAX_BINARIO: usize = 1 << 22;
/// `DND_CP_MSG_TYPE_DND` y `DND_CP_MSG_SRC_GUEST`.
const DE_ARRASTRE: u32 = 1;
const DEL_INVITADO: u32 = 3;
/// `DNDCP_CMD_*`.
const SALUDO: u32 = 1;
const SALUDO_CONTESTADO: u32 = 2;
const PEDIR_SIGUIENTE: u32 = 3;
/// `DND_CMD_*`.
const EMPEZAR: u32 = 1005;
const EMPEZADO: u32 = 1006;
const SOLTAR: u32 = 1007;
const SOLTADO: u32 = 1008;
const CANCELAR: u32 = 1009;
const EFECTO: u32 = 1014;
const ARCHIVOS_LISTOS: u32 = 1016;
const PREGUNTA_SALIDA: u32 = 1018;
const NADA_QUE_SACAR: u32 = 1019;
/// `DND_CP_CAP_VALID`, `DND` y `FILE_DND`.
const RASGOS: u32 = 1 | 1 << 1 | 1 << 9;
/// `DROP_NONE` y `DROP_COPY`.
const NO_ACEPTA: u32 = 0;
const COPIA: u32 = 1;
/// `CPFORMAT_FILELIST` y `CPFORMAT_MAX`.
const LISTA_DE_ARCHIVOS: u32 = 2;
const FORMATOS: u32 = 11;

struct Parcial {
    comando: u32,
    sesion: u32,
    estado: u32,
    total: usize,
    datos: Vec<u8>,
}

#[derive(Default)]
pub struct Arrastre {
    /// La sesión de arrastre aceptada y si ya se soltó.
    sesion: Option<(u32, bool)>,
    parcial: Option<Parcial>,
    pub servidor: Servidor,
}

fn u32_en(d: &[u8], en: usize) -> Option<u32> {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
}

/// Un mensaje de los que se mandan, que siempre caben en un paquete.
fn armar(comando: u32, sesion: u32, parametros: [u32; 3], binario: &[u8]) -> Vec<u8> {
    let largo = binario.len() as u32;
    let [a, b, c] = parametros;
    let mut m = Vec::with_capacity(CABECERA + binario.len());
    // Orden, tipo, origen, sesión, estado, seis parámetros y los tres largos.
    for n in [comando, DE_ARRASTRE, DEL_INVITADO, sesion, 0, a, b, c, 0, 0, 0, largo, 0, largo] {
        m.extend_from_slice(&n.to_le_bytes());
    }
    m.extend_from_slice(binario);
    m
}

/// El saludo, con la versión 4.0 y lo que se sabe hacer.
pub fn saludo() -> Vec<u8> {
    armar(SALUDO, 0, [4, 0, RASGOS], &[])
}

/// Si el portapapeles serializado trae una lista de archivos.
fn trae_archivos(binario: &[u8]) -> bool {
    let formatos = u32_en(binario, 0).unwrap_or(0).min(FORMATOS);
    let mut en = 4usize;
    for formato in 1..formatos {
        let (Some(&existe), Some(largo)) = (binario.get(en), u32_en(binario, en + 1)) else { break };
        if formato == LISTA_DE_ARCHIVOS {
            return existe != 0;
        }
        let datos = if existe != 0 { largo as usize } else { 0 };
        let Some(siguiente) = en.checked_add(5).and_then(|n| n.checked_add(datos)) else { break };
        en = siguiente;
    }
    false
}

impl Arrastre {
    /// Abandona lo que hubiera en curso.
    pub fn abandonar(&mut self, sucesos: &mut Vec<Suceso>) {
        self.sesion = None;
        self.parcial = None;
        self.servidor.terminar(false, sucesos);
    }

    /// Un paquete del anfitrión; `acepta` si hay quien reciba archivos.
    /// Devuelve los paquetes que contestar.
    pub fn paquete(&mut self, paquete: &[u8], acepta: bool, sucesos: &mut Vec<Suceso>) -> Vec<Vec<u8>> {
        let campo = |en| u32_en(paquete, en).map(|n| n as usize);
        let (Some(total), Some(desde), Some(largo)) = (campo(44), campo(48), campo(52)) else { return Vec::new() };
        let (Some(comando), Some(tipo), Some(sesion), Some(estado)) =
            (u32_en(paquete, 0), u32_en(paquete, 4), u32_en(paquete, 12), u32_en(paquete, 16))
        else {
            return Vec::new();
        };
        let valido = paquete.len() == CABECERA + largo
            && largo <= MAX_EN_PAQUETE
            && total <= MAX_BINARIO
            && desde.checked_add(largo).is_some_and(|fin| fin <= total);
        if tipo != DE_ARRASTRE || !valido {
            return Vec::new();
        }
        let carga = paquete.get(CABECERA..).unwrap_or_default();
        if total <= MAX_EN_PAQUETE {
            return self.mensaje(comando, sesion, estado, carga, acepta, sucesos);
        }
        // Un mensaje grande llega de a partes, cada una pedida.
        if desde == 0 {
            self.parcial = Some(Parcial { comando, sesion, estado, total, datos: Vec::new() });
        }
        let Some(p) = &mut self.parcial else { return Vec::new() };
        if p.sesion != sesion || p.total != total || p.datos.len() != desde {
            self.parcial = None;
            return Vec::new();
        }
        p.datos.extend_from_slice(carga);
        if p.datos.len() < p.total {
            let recibido = p.datos.len() as u32;
            return alloc::vec![armar(PEDIR_SIGUIENTE, sesion, [p.comando, total as u32, recibido], &[])];
        }
        match self.parcial.take() {
            Some(p) => self.mensaje(p.comando, p.sesion, p.estado, &p.datos, acepta, sucesos),
            None => Vec::new(),
        }
    }

    fn mensaje(
        &mut self,
        comando: u32,
        sesion: u32,
        estado: u32,
        binario: &[u8],
        acepta: bool,
        sucesos: &mut Vec<Suceso>,
    ) -> Vec<Vec<u8>> {
        match comando {
            EMPEZAR => {
                self.servidor.terminar(false, sucesos);
                let sirve = acepta && trae_archivos(binario);
                self.sesion = sirve.then_some((sesion, false));
                let efecto = if sirve { COPIA } else { NO_ACEPTA };
                alloc::vec![armar(EMPEZADO, sesion, [4, 0, 0], &[]), armar(EFECTO, sesion, [efecto, 0, 0], &[])]
            }
            SOLTAR if self.sesion == Some((sesion, false)) => {
                self.sesion = Some((sesion, true));
                let carpeta = self.servidor.empezar(sucesos);
                alloc::vec![armar(SOLTADO, sesion, [0; 3], &carpeta)]
            }
            CANCELAR => {
                self.abandonar(sucesos);
                Vec::new()
            }
            ARCHIVOS_LISTOS => {
                // Estado 0: el anfitrión copió todo.
                self.servidor.terminar(estado == 0, sucesos);
                self.sesion = None;
                Vec::new()
            }
            // Nada sale de aquí hacia el anfitrión.
            PREGUNTA_SALIDA => alloc::vec![armar(NADA_QUE_SACAR, sesion, [0; 3], &[])],
            SALUDO_CONTESTADO => Vec::new(),
            _ => Vec::new(),
        }
    }
}
