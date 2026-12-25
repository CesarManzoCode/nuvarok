//! Carga de tablas de definiciones (DSDT, SSDT, PSDT, `Load` y `LoadTable`),
//! `Unload`, `DataTableRegion`, manejadores de regiones e inicio de los
//! objetos (`_REG`, `_STA` e `_INI`, ACPI 6.x, 6.5.1 y 6.5.4).

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::analisis::{Codigo, Flujo, Marco};
use super::espacio::IdNodo;
use super::espacios;
use super::interprete::{Interprete, TablaAml};
use super::nombres::NombreAml;
use super::objetos::{ClaseCampo, Dato, EstadoPci, Objeto, Region, prestar};
use super::regiones::{ManejadorRegion, Servidor, ServidorEspacio};
use super::{ErrorAml, MAX_BUFER};
use crate::acpi::tablas::{LARGO_CABECERA, firma_texto, suma};

/// Firmas de tablas que se pueden cargar como código.
const FIRMAS_CARGABLES: [[u8; 4]; 2] = [*b"SSDT", *b"PSDT"];

/// `true` si un campo de la cabecera (OEM ID u OEM Table ID) coincide con lo
/// que pide `LoadTable`: el texto pedido al principio y el resto relleno con
/// ceros o espacios. Un texto vacío coincide con cualquiera.
fn campo_coincide(campo: &[u8], buscado: &[u8]) -> bool {
    if buscado.is_empty() {
        return true;
    }
    match campo.split_at_checked(buscado.len()) {
        Some((inicio, resto)) => inicio == buscado && resto.iter().all(|&c| c == 0 || c == b' '),
        None => false,
    }
}

/// Texto de un operando para los mensajes.
fn texto(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Busca una tabla del firmware por firma, OEM ID y OEM Table ID.
fn buscar_tabla_firmware(firma: &[u8], oem: &[u8], oem_tabla: &[u8]) -> Option<(&'static [u8], usize)> {
    let firma: [u8; 4] = firma.try_into().ok()?;
    for i in 0.. {
        let tabla = crate::acpi::tabla(firma, i)?;
        if tabla.len() >= LARGO_CABECERA && campo_coincide(&tabla[10..16], oem) && campo_coincide(&tabla[16..24], oem_tabla) {
            return Some((tabla, i));
        }
    }
    None
}

impl Interprete {
    // --- Carga ---------------------------------------------------------------------------

    /// Carga la DSDT y todas las SSDT y PSDT del firmware.
    pub(super) fn cargar_tablas(&mut self) -> Result<(), ErrorAml> {
        let dsdt = crate::acpi::dsdt().ok_or_else(|| fallo!(NoEncontrado, "el firmware no entregó DSDT"))?;
        // La revisión de la DSDT fija el ancho de los enteros de todo el espacio.
        self.entero_32 = dsdt.get(8).copied().unwrap_or(2) < 2;
        if self.entero_32 {
            crate::info!("AML: la DSDT es de revisión 1: los enteros son de 32 bits");
        }
        let raiz = self.espacio.raiz();
        let mut fallidas = 0usize;
        if self
            .cargar_codigo(*b"DSDT", String::from("DSDT"), Codigo::Firmware(dsdt), raiz)
            .is_err()
        {
            fallidas += 1;
        }
        for firma in FIRMAS_CARGABLES {
            for i in 0.. {
                let Some(tabla) = crate::acpi::tabla(firma, i) else {
                    break;
                };
                let etiqueta = format!("{}#{}", firma_texto(&firma), i);
                if self.cargar_codigo(firma, etiqueta, Codigo::Firmware(tabla), raiz).is_err() {
                    fallidas += 1;
                }
            }
        }
        let metodos = self
            .espacio
            .preorden()
            .into_iter()
            .filter(|&id| matches!(self.espacio.objeto(id), Some(Objeto::Metodo(_))))
            .count();
        crate::info!(
            "AML: {} tablas cargadas ({} con errores), {} objetos en el espacio de nombres, {} métodos",
            self.tablas.len(),
            fallidas,
            self.espacio.cantidad(),
            metodos
        );
        Ok(())
    }

    /// Carga una tabla de definiciones con `raiz` como ámbito inicial.
    /// Devuelve su índice. Los errores se registran aquí.
    fn cargar_codigo(&mut self, firma: [u8; 4], etiqueta: String, codigo: Codigo, raiz: IdNodo) -> Result<u16, ErrorAml> {
        let bytes = codigo.bytes();
        if bytes.len() < LARGO_CABECERA {
            let e = fallo!(Formato, "la tabla {} mide {} bytes, menos que su cabecera", etiqueta, bytes.len());
            crate::error!("AML: {}", e);
            return Err(e);
        }
        let declarado = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        if !(LARGO_CABECERA..=bytes.len()).contains(&declarado) {
            let e = fallo!(
                Formato,
                "la tabla {} declara {} bytes y tiene {}",
                etiqueta,
                declarado,
                bytes.len()
            );
            crate::error!("AML: {}", e);
            return Err(e);
        }
        let indice = u16::try_from(self.tablas.len()).map_err(|_| fallo!(Limite, "demasiadas tablas cargadas"))?;
        self.tablas.push(TablaAml {
            firma,
            etiqueta: etiqueta.clone(),
            codigo: codigo.clone(),
            viva: true,
        });
        let antes = self.espacio.cantidad();
        let mut marco = Marco::carga(codigo, indice, raiz, LARGO_CABECERA);
        let resultado = self.ejecutar_lista(&mut marco, declarado);
        let creados = self.espacio.cantidad().saturating_sub(antes);
        match resultado {
            Ok(Flujo::Seguir) => {
                crate::info!("AML: {} cargada ({} bytes, {} objetos)", etiqueta, declarado, creados);
                Ok(indice)
            }
            Ok(_) => {
                let e = fallo!(Formato, "Break o Continue fuera de un While al cargar {}", etiqueta);
                crate::error!("AML: {}", e);
                Err(e)
            }
            Err(e) => {
                crate::error!(
                    "AML: la carga de {} se detuvo: {} ({} objetos creados hasta ahí)",
                    etiqueta,
                    e,
                    creados
                );
                Err(e)
            }
        }
    }

    // --- Inicio de objetos ------------------------------------------------------------------

    /// Ejecuta `_REG` de los espacios que atiende el núcleo y después los
    /// `_INI`: `\_INI`, `\_SB._INI`, y cada aparato presente según `_STA`,
    /// del padre a los hijos en el orden de definición. Un aparato ausente y
    /// no funcional no se recorre por dentro; uno ausente pero funcional sí,
    /// sin ejecutar su `_INI`.
    pub(super) fn inicializar_objetos(&mut self) {
        for espacio in [espacios::MEMORIA, espacios::ES, espacios::CONFIG_PCI] {
            self.ejecutar_reg(espacio);
        }
        if let Some(manejador) = crate::acpi::embebido::desde_ecdt()
            && let Err(e) = self.instalar_manejador(espacios::CONTROLADOR_EMBEBIDO, manejador)
        {
            crate::error!("AML: no se pudo atender el controlador embebido de la ECDT: {}", e);
        }
        let raiz = self.espacio.raiz();
        let mut ejecutados = 0usize;
        let mut presentes = 0usize;
        let mut errores = 0usize;
        if let Some(ini) = self.hijo(raiz, b"_INI") {
            self.correr_ini(ini, &mut ejecutados, &mut errores);
        }
        let sb = self.hijo(raiz, b"_SB_");
        if let Some(ini) = sb.and_then(|sb| self.hijo(sb, b"_INI")) {
            self.correr_ini(ini, &mut ejecutados, &mut errores);
        }
        let mut pendientes: Vec<IdNodo> = self.espacio.hijos_en_orden(raiz).into_iter().rev().collect();
        while let Some(id) = pendientes.pop() {
            let es_aparato = self.espacio.objeto(id).is_some_and(|o| o.es_aparato());
            let mut recorrer_hijos = true;
            if es_aparato && Some(id) != sb {
                match self.estado_aparato(id) {
                    Ok(estado) => {
                        if estado & 0x01 != 0 {
                            presentes += 1;
                            if let Some(ini) = self.hijo(id, b"_INI") {
                                self.correr_ini(ini, &mut ejecutados, &mut errores);
                            }
                        } else if estado & 0x08 == 0 {
                            recorrer_hijos = false;
                        }
                    }
                    Err(e) => {
                        crate::aviso!(
                            "AML: _STA de {} falló ({}); no se ejecuta su _INI",
                            self.espacio.ruta(id),
                            e
                        );
                        errores += 1;
                    }
                }
            }
            if recorrer_hijos {
                pendientes.extend(self.espacio.hijos_en_orden(id).into_iter().rev());
            }
        }
        crate::info!(
            "AML: inicio de objetos: {} aparatos presentes, {} _INI ejecutados, {} errores",
            presentes,
            ejecutados,
            errores
        );
    }

    /// `_STA` de un aparato (0x0F si no tiene: presente, habilitado, visible y funcional).
    pub(super) fn estado_aparato(&mut self, id: IdNodo) -> Result<u64, ErrorAml> {
        let es_raiz = self.sin_metodo_en_curso();
        let resultado = self.entero_hijo(id, b"_STA");
        if es_raiz {
            self.terminar_evaluacion();
        }
        Ok(resultado?.unwrap_or(0x0F))
    }

    fn correr_ini(&mut self, ini: IdNodo, ejecutados: &mut usize, errores: &mut usize) {
        match self.ejecutar_metodo(ini, Vec::new()) {
            Ok(_) => *ejecutados += 1,
            Err(e) => {
                crate::error!("AML: {} falló: {}", self.espacio.ruta(ini), e);
                *errores += 1;
            }
        }
    }

    /// Ejecuta `_REG(espacio, 1)` en cada aparato que tenga regiones de ese
    /// espacio y todavía no lo haya recibido.
    fn ejecutar_reg(&mut self, espacio: u8) {
        let mut aparatos: Vec<IdNodo> = Vec::new();
        for id in self.espacio.preorden() {
            let es_del_espacio = matches!(self.espacio.objeto(id), Some(Objeto::Region(r)) if r.espacio == espacio);
            if !es_del_espacio {
                continue;
            }
            if let Some(padre) = self.espacio.padre(id) {
                if !aparatos.contains(&padre) {
                    aparatos.push(padre);
                }
            }
        }
        for aparato in aparatos {
            if !self.reg_conectados.insert((aparato, espacio)) {
                continue;
            }
            let Some(reg) = self.hijo(aparato, b"_REG") else {
                continue;
            };
            let argumentos = alloc::vec![Dato::Entero(u64::from(espacio)), Dato::Entero(1)];
            match self.ejecutar_metodo(reg, argumentos) {
                Ok(_) => crate::depurar!(
                    "AML: {}({}, 1)",
                    self.espacio.ruta(reg),
                    espacios::nombre(espacio)
                ),
                Err(e) => crate::error!(
                    "AML: {}({}, 1) falló: {}",
                    self.espacio.ruta(reg),
                    espacios::nombre(espacio),
                    e
                ),
            }
        }
    }

    /// Ejecuta los `_REG` pendientes de todos los espacios con quien los
    /// atienda (después de cargar una tabla nueva).
    fn ejecutar_reg_pendientes(&mut self) {
        let mut atendidos: Vec<u8> = alloc::vec![espacios::MEMORIA, espacios::ES, espacios::CONFIG_PCI];
        atendidos.extend(self.manejadores.keys().copied());
        for espacio in atendidos {
            self.ejecutar_reg(espacio);
        }
        let servidores: Vec<u64> = self.servidores.iter().map(|s| s.id).collect();
        for id in servidores {
            self.conectar_servidor(id);
        }
    }

    // --- Espacios atendidos desde modo usuario ------------------------------------------------

    /// Anota un controlador (ver `aml::agregar_servidor`).
    pub(super) fn agregar_servidor(&mut self, id: u64, espacio: u8, ruta: &str, atiende: Arc<dyn ServidorEspacio>) -> Result<(), ErrorAml> {
        if espacios::propio_del_nucleo(espacio) || self.manejadores.contains_key(&espacio) {
            return Err(fallo!(YaExiste, "el núcleo ya atiende el espacio {}", espacios::nombre(espacio)));
        }
        let nodo = self.buscar_texto(ruta)?;
        let ruta = self.espacio.ruta(nodo);
        if self.servidores.iter().any(|s| s.espacio == espacio && s.ruta == ruta) {
            return Err(fallo!(YaExiste, "{} ya atiende el espacio {}", ruta, espacios::nombre(espacio)));
        }
        self.servidores
            .try_reserve(1)
            .map_err(|_| fallo!(SinMemoria, "no hay memoria para el controlador de {}", ruta))?;
        crate::info!("AML: {} atiende el espacio {} ({:#04x})", ruta, espacios::nombre(espacio), espacio);
        self.servidores.push(Servidor { id, espacio, ruta, atiende });
        Ok(())
    }

    /// Los aparatos con regiones que atiende ese controlador.
    fn aparatos_de_servidor(&self, id: u64) -> (u8, Vec<IdNodo>) {
        let Some(indice) = self.servidores.iter().position(|s| s.id == id) else {
            return (0, Vec::new());
        };
        let espacio = self.servidores[indice].espacio;
        let mut aparatos = Vec::new();
        for nodo in self.espacio.preorden() {
            let Some(Objeto::Campo(campo)) = self.espacio.objeto(nodo) else {
                continue;
            };
            let (ClaseCampo::Region(region) | ClaseCampo::Banco { region, .. }) = campo.clase else {
                continue;
            };
            if !matches!(self.espacio.objeto(region), Some(Objeto::Region(r)) if r.espacio == espacio) {
                continue;
            }
            let conexion = campo.conexion.as_deref().map(|v| v.as_slice());
            if self.indice_servidor(region, espacio, conexion) != Some(indice) {
                continue;
            }
            if let Some(padre) = self.espacio.padre(region)
                && !aparatos.contains(&padre)
            {
                aparatos.push(padre);
            }
        }
        (espacio, aparatos)
    }

    /// `_REG(espacio, 1)` en los aparatos del controlador que falten.
    pub(super) fn conectar_servidor(&mut self, id: u64) {
        let (espacio, aparatos) = self.aparatos_de_servidor(id);
        for aparato in aparatos {
            if self.reg_conectados.insert((aparato, espacio)) {
                self.correr_reg(aparato, espacio, true);
            }
        }
    }

    /// Quita el controlador y avisa con `_REG(espacio, 0)`.
    pub(super) fn quitar_servidor(&mut self, id: u64) {
        let (espacio, aparatos) = self.aparatos_de_servidor(id);
        if let Some(i) = self.servidores.iter().position(|s| s.id == id) {
            let quitado = self.servidores.remove(i);
            crate::info!("AML: {} deja de atender el espacio {}", quitado.ruta, espacios::nombre(espacio));
        }
        for aparato in aparatos {
            if self.reg_conectados.remove(&(aparato, espacio)) {
                self.correr_reg(aparato, espacio, false);
            }
        }
    }

    fn correr_reg(&mut self, aparato: IdNodo, espacio: u8, conectar: bool) {
        let Some(reg) = self.hijo(aparato, b"_REG") else {
            return;
        };
        let argumentos = alloc::vec![Dato::Entero(u64::from(espacio)), Dato::Entero(u64::from(conectar))];
        if let Err(e) = self.ejecutar_metodo(reg, argumentos) {
            crate::error!(
                "AML: {}({}, {}) falló: {}",
                self.espacio.ruta(reg),
                espacios::nombre(espacio),
                u8::from(conectar),
                e
            );
        }
    }

    /// Instala el manejador de un espacio y conecta sus regiones con `_REG`.
    pub(super) fn instalar_manejador(&mut self, espacio: u8, manejador: Box<dyn ManejadorRegion>) -> Result<(), ErrorAml> {
        if espacios::propio_del_nucleo(espacio) {
            return Err(fallo!(
                YaExiste,
                "el núcleo ya atiende el espacio {}",
                espacios::nombre(espacio)
            ));
        }
        if self.manejadores.contains_key(&espacio) {
            return Err(fallo!(
                YaExiste,
                "ya hay un manejador para el espacio {}",
                espacios::nombre(espacio)
            ));
        }
        self.manejadores.insert(espacio, manejador);
        crate::info!(
            "AML: manejador instalado para el espacio {} ({:#04x})",
            espacios::nombre(espacio),
            espacio
        );
        self.ejecutar_reg(espacio);
        Ok(())
    }

    // --- Load, LoadTable y Unload -----------------------------------------------------------------

    /// Un operando convertido a cadena (para `LoadTable` y `DataTableRegion`).
    fn cadena_operando(&mut self, m: &mut Marco) -> Result<Vec<u8>, ErrorAml> {
        let dato = self.termino(m)?;
        self.a_cadena(dato)
    }

    /// `Load(objeto, destino)`: carga una tabla guardada en una región, un
    /// campo o un búfer y guarda su manija en el destino.
    pub(super) fn op_cargar(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let nombre = m.nombre()?;
        let destino = self.destino(m, true)?;
        let id = self
            .buscar(m.ambito, &nombre)
            .ok_or_else(|| fallo!(NoEncontrado, "Load de {}, que no existe", nombre.texto()))?;
        let bytes = self.bytes_para_cargar(id)?;
        let firma = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if !FIRMAS_CARGABLES.contains(&firma) && &firma[..3] != b"OEM" {
            return Err(fallo!(
                Formato,
                "Load de una tabla con firma {:?}; solo se cargan SSDT, PSDT u OEMx",
                core::str::from_utf8(&firma).unwrap_or("????")
            ));
        }
        if suma(&bytes) != 0 {
            crate::aviso!("AML: la tabla de Load({}) tiene la suma de verificación mala; se usa igual", nombre.texto());
        }
        let etiqueta = format!("Load#{}", self.tablas.len());
        let indice = self.cargar_codigo(firma, etiqueta, Codigo::Cargado(Rc::from(bytes)), self.espacio.raiz())?;
        self.ejecutar_reg_pendientes();
        self.guardar(m, &destino, Dato::Tabla(indice))?;
        Ok(self.logico(true))
    }

    /// Los bytes de la tabla que señala el operando de `Load`.
    fn bytes_para_cargar(&mut self, id: IdNodo) -> Result<Vec<u8>, ErrorAml> {
        let es_region = matches!(self.espacio.objeto(id), Some(Objeto::Region(_)));
        let bytes = if es_region {
            let cabecera = self.leer_bytes_region(id, 0, LARGO_CABECERA)?;
            let largo = u32::from_le_bytes([cabecera[4], cabecera[5], cabecera[6], cabecera[7]]) as usize;
            if !(LARGO_CABECERA..=MAX_BUFER).contains(&largo) {
                return Err(fallo!(Formato, "la tabla de Load declara un largo imposible ({})", largo));
            }
            self.leer_bytes_region(id, 0, largo)?
        } else {
            let dato = self.valor_nodo(id)?;
            match self.resolver(dato)? {
                Dato::Bufer(b) => prestar(&b)?.clone(),
                otro => {
                    return Err(fallo!(
                        TipoInvalido,
                        "Load de un {}; se espera una región, un campo o un búfer",
                        otro.nombre_tipo()
                    ));
                }
            }
        };
        if bytes.len() < LARGO_CABECERA {
            return Err(fallo!(Formato, "la tabla de Load mide {} bytes", bytes.len()));
        }
        let largo = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        if !(LARGO_CABECERA..=bytes.len()).contains(&largo) {
            return Err(fallo!(
                Formato,
                "la tabla de Load declara {} bytes y hay {}",
                largo,
                bytes.len()
            ));
        }
        let mut bytes = bytes;
        bytes.truncate(largo);
        Ok(bytes)
    }

    /// `LoadTable(firma, oem, oem_tabla, raíz, ruta_parámetro, parámetro)`.
    /// Si la tabla no existe devuelve 0, como dice la especificación.
    pub(super) fn op_cargar_tabla(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let firma = self.cadena_operando(m)?;
        let oem = self.cadena_operando(m)?;
        let oem_tabla = self.cadena_operando(m)?;
        let ruta_raiz = self.cadena_operando(m)?;
        let ruta_parametro = self.cadena_operando(m)?;
        let parametro = self.termino(m)?;
        let Some((tabla, i)) = buscar_tabla_firmware(&firma, &oem, &oem_tabla) else {
            crate::aviso!(
                "AML: LoadTable(\"{}\", \"{}\", \"{}\"): el firmware no tiene esa tabla",
                texto(&firma),
                texto(&oem),
                texto(&oem_tabla)
            );
            return Ok(Dato::Entero(0));
        };
        if let Some(indice) = self.tablas.iter().position(|t| t.viva && t.codigo.es_tabla(tabla)) {
            crate::aviso!(
                "AML: LoadTable(\"{}\") pide una tabla ya cargada ({})",
                texto(&firma),
                self.tablas[indice].etiqueta
            );
            return Ok(Dato::Tabla(indice as u16));
        }
        let raiz = if ruta_raiz.is_empty() {
            self.espacio.raiz()
        } else {
            let nombre = NombreAml::desde_texto(&texto(&ruta_raiz))?;
            self.buscar(m.ambito, &nombre)
                .ok_or_else(|| fallo!(NoEncontrado, "LoadTable: la raíz {} no existe", texto(&ruta_raiz)))?
        };
        let firma4 = [firma[0], firma[1], firma[2], firma[3]];
        let etiqueta = format!("{}#{}", firma_texto(&firma4), i);
        let indice = self.cargar_codigo(firma4, etiqueta, Codigo::Firmware(tabla), raiz)?;
        self.ejecutar_reg_pendientes();
        if !ruta_parametro.is_empty() {
            let nombre = NombreAml::desde_texto(&texto(&ruta_parametro))?;
            let id = self.buscar(raiz, &nombre).ok_or_else(|| {
                fallo!(NoEncontrado, "LoadTable: el parámetro {} no existe", texto(&ruta_parametro))
            })?;
            self.guardar_en_nodo(id, parametro)?;
        }
        Ok(Dato::Tabla(indice))
    }

    /// `Unload(manija)`: quita todos los objetos que creó esa tabla.
    pub(super) fn op_descargar(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let destino = self.destino(m, true)?;
        let valor = self.leer_destino(m, &destino)?;
        let indice = match self.resolver(valor)? {
            Dato::Tabla(i) => i,
            otro => return Err(fallo!(TipoInvalido, "Unload de un {}", otro.nombre_tipo())),
        };
        let Some(tabla) = self.tablas.get_mut(usize::from(indice)) else {
            return Err(fallo!(NoEncontrado, "Unload de una tabla que no existe ({})", indice));
        };
        if !tabla.viva {
            return Err(fallo!(ArgumentoInvalido, "Unload de {}, que ya se descargó", tabla.etiqueta));
        }
        tabla.viva = false;
        let etiqueta = tabla.etiqueta.clone();
        let firma = tabla.firma;
        let nodos: Vec<IdNodo> = self
            .espacio
            .preorden()
            .into_iter()
            .filter(|&id| self.espacio.nodo(id).is_some_and(|n| n.tabla == Some(indice)))
            .collect();
        for id in &nodos {
            self.espacio.quitar(*id);
        }
        crate::info!(
            "AML: {} ({}) descargada; se quitaron {} objetos",
            etiqueta,
            firma_texto(&firma),
            nodos.len()
        );
        Ok(Dato::Ninguno)
    }

    /// `DataTableRegion(nombre, firma, oem, oem_tabla)`.
    pub(super) fn def_region_tabla(&mut self, m: &mut Marco) -> Result<Dato, ErrorAml> {
        let nombre = m.nombre()?;
        let firma = self.cadena_operando(m)?;
        let oem = self.cadena_operando(m)?;
        let oem_tabla = self.cadena_operando(m)?;
        let (tabla, _) = buscar_tabla_firmware(&firma, &oem, &oem_tabla).ok_or_else(|| {
            fallo!(
                NoEncontrado,
                "DataTableRegion: el firmware no tiene la tabla \"{}\"",
                texto(&firma)
            )
        })?;
        self.crear_objeto(
            m,
            &nombre,
            Objeto::Region(Region {
                espacio: espacios::TABLA_DATOS,
                base: 0,
                largo: tabla.len() as u64,
                pci: EstadoPci::SinResolver,
                datos: Some(tabla),
            }),
        )?;
        Ok(Dato::Ninguno)
    }
}
