//! Llamadas de aparatos, interrupciones, puertos de E/S, pantalla y ACPI.
//!
//! Las que reciben un recurso lo exigen con `objetos::recurso::exigir`; las
//! demás obran sobre un objeto (aparato, dominio, interrupción) que solo se
//! consigue con ese recurso, y piden los derechos de la manija.

use alloc::sync::Arc;
use alloc::vec::Vec;

use comun::llamadas::{
    CONSULTAR_VIRTUALES, Error, FIJAR_CONTIGUO, InfoAparato, InfoPantalla, ModoInterrupcion, PlataformaInterrupcion, TipoRecurso, derechos,
    mapeo, proteccion_base, valor_acpi,
};

use super::objetos::{agregar_manija, proceso_actual};
use super::usuario::{self, MAX_BLOQUE, MAX_TEXTO};
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::aparatos::iommu;
use crate::aparatos::pci::Direccion;
use crate::aparatos::{self, Aparato, AparatoAcpi, DominioDma, InterrupcionUsuario, pantalla, puertos};
use crate::cpu::{MAX_CPUS, MarcoInterrupcion};
use crate::memoria::{ObjetoMemoria, PAGINA, alinear_arriba};
use crate::objetos::recurso;
use crate::objetos::{Objeto, Puerto};

/// Argumentos de ACPI como mucho (ACPI admite 7).
const MAX_ARGUMENTOS_ACPI: u32 = 7;
/// Anidamiento máximo de paquetes en los argumentos de ACPI.
const MAX_ANIDAMIENTO_ACPI: u32 = 16;

pub(super) fn manija(valor: u64) -> Result<u32, Error> {
    a_u32(valor).map_err(|_| Error::ManijaInvalida)
}

fn modo(valor: u64) -> Result<ModoInterrupcion, Error> {
    match valor {
        0 => Ok(ModoInterrupcion::Linea),
        1 => Ok(ModoInterrupcion::Msi),
        2 => Ok(ModoInterrupcion::MsiX),
        _ => Err(Error::ArgumentoInvalido),
    }
}

fn aparato(valor: u64, derechos_pedidos: u32) -> Result<Arc<Aparato>, Error> {
    proceso_actual()?.manijas().obtener_como::<Aparato>(manija(valor)?, derechos_pedidos)
}

fn interrupcion(valor: u64, derechos_pedidos: u32) -> Result<Arc<InterrupcionUsuario>, Error> {
    proceso_actual()?.manijas().obtener_como::<InterrupcionUsuario>(manija(valor)?, derechos_pedidos)
}

/// Agrega la manija de una interrupción recién creada; si no se puede, la
/// revoca (sin manija nadie la cerraría).
pub(super) fn entregar_interrupcion(i: Arc<InterrupcionUsuario>) -> Resultado {
    let objeto: Arc<dyn Objeto> = i.clone();
    match agregar_manija(objeto) {
        Ok(m) => Ok(Salida::uno(u64::from(m))),
        Err(e) => {
            i.revocar();
            Err(e)
        }
    }
}

// --- Aparatos ------------------------------------------------------------------------------

/// `AparatoEventos(recurso, puerto, clave) -> generación actual`. Suscribe el
/// puerto (`ESCRIBIR`) a los avisos de aparatos (`paquete::APARATO`).
pub fn aparato_eventos(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, puerto, clave, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Aparatos)?;
    let puerto = proceso_actual()?.manijas().obtener_como::<Puerto>(manija(puerto)?, derechos::ESCRIBIR)?;
    let generacion = aparatos::presencia::suscribir(puerto, clave)?;
    // La generación crece de a uno por aviso: nunca llega al bit 63.
    Ok(Salida::uno(generacion & (u64::MAX >> 1)))
}

/// `AparatoEnumerar(recurso, indice, *InfoAparato) -> 0`; `rdx` = cantidad de
/// aparatos. Fuera de rango: `NoEncontrado` con la cantidad en `rdx`.
pub fn aparato_enumerar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, indice, destino, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Aparatos)?;
    let total = aparatos::funciones().count() as u64;
    let info: InfoAparato = match a_largo(indice).ok().and_then(aparatos::info) {
        Some(i) => i,
        None => {
            marco.rdx = total;
            return Err(Error::NoEncontrado);
        }
    };
    usuario::escribir(destino, &info)?;
    Ok(Salida::dos(0, total))
}

/// `AparatoRanura(recurso, operacion, indice o direccion, *InfoRanura, plazo,
/// opciones) -> 0`.
pub fn aparato_ranura(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, operacion, clave, destino, plazo, opciones] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Aparatos)?;
    let info = aparatos::caliente::ranura(a_u32(operacion)?, clave, plazo as i64, opciones)?;
    if destino != 0 {
        usuario::escribir(destino, &info)?;
    }
    Ok(Salida::NADA)
}

/// `AparatoBarTamano(recurso, direccion, bar, tamano, *InfoBarRedimensionable) -> 0`.
pub fn aparato_bar_tamano(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, direccion, bar, tamano, destino, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Aparatos)?;
    let d = Direccion::desde_empacada(direccion)?;
    let bar = a_largo(bar)?;
    if tamano != 0 {
        aparatos::redimension::cambiar(d, bar, tamano)?;
    }
    if destino != 0 {
        usuario::escribir(destino, &aparatos::redimension::consultar(d, bar)?)?;
    }
    Ok(Salida::NADA)
}

/// `AparatoVirtuales(recurso, direccion, cantidad, *InfoFuncionesVirtuales) -> 0`.
pub fn aparato_virtuales(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, direccion, cantidad, destino, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Aparatos)?;
    let d = Direccion::desde_empacada(direccion)?;
    if cantidad != CONSULTAR_VIRTUALES {
        aparatos::virtuales::cambiar(d, cantidad)?;
    }
    if destino != 0 {
        usuario::escribir(destino, &aparatos::virtuales::consultar(d)?)?;
    }
    Ok(Salida::NADA)
}

/// `AparatoObtener(recurso, segmento_bus_disp_func) -> manija aparato`.
pub fn aparato_obtener(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, direccion, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Aparatos)?;
    let d = Direccion::desde_empacada(direccion)?;
    let indice = aparatos::buscar(d).ok_or(Error::NoEncontrado)?;
    let proceso = proceso_actual()?;
    let a = aparatos::aparato::entregar(indice, &proceso)?;
    // Si la manija no se puede agregar, al soltar `a` se suelta la entrega.
    let m = agregar_manija(a)?;
    Ok(Salida::uno(u64::from(m)))
}

/// `AparatoConfigLeer(aparato, desplazamiento, ancho) -> valor`.
pub fn aparato_config_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, desplazamiento, ancho, ..] = argumentos(marco);
    let a = aparato(a, derechos::LEER)?;
    Ok(Salida::uno(u64::from(a.config_leer(desplazamiento, ancho)?)))
}

/// `AparatoConfigEscribir(aparato, desplazamiento, ancho, valor) -> 0`.
pub fn aparato_config_escribir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, desplazamiento, ancho, valor, ..] = argumentos(marco);
    let a = aparato(a, derechos::ESCRIBIR)?;
    let todo = proceso_actual()?.levantada(proteccion_base::CONFIGURACION);
    a.config_escribir(desplazamiento, ancho, valor, todo)?;
    Ok(Salida::NADA)
}

/// `AparatoBar(aparato, numero_bar) -> manija memoria`; `rdx` = tamaño. Un BAR
/// de E/S habilita sus puertos al proceso y devuelve 0.
pub fn aparato_bar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, numero, ..] = argumentos(marco);
    let a = aparato(a, derechos::MAPEAR)?;
    let proceso = proceso_actual()?;
    let (memoria, tamano) = a.bar(numero, &proceso)?;
    match memoria {
        Some(m) => {
            let objeto: Arc<dyn Objeto> = m;
            Ok(Salida::dos(u64::from(agregar_manija(objeto)?), tamano))
        }
        None => Ok(Salida::dos(0, tamano)),
    }
}

/// `AparatoInterrupcion(aparato, modo, indice) -> manija interrupción`.
pub fn aparato_interrupcion(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, m, indice, ..] = argumentos(marco);
    let a = aparato(a, derechos::ESCRIBIR)?;
    let i = a.interrupcion(modo(m)?, indice)?;
    entregar_interrupcion(i)
}

/// `AparatoDominioDma(aparato) -> manija dominio`.
pub fn aparato_dominio_dma(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, ..] = argumentos(marco);
    let manijas = proceso_actual()?;
    let m = manija(a)?;
    let d: Arc<dyn Objeto> = match manijas.manijas().obtener_como::<AparatoAcpi>(m, derechos::ESCRIBIR) {
        Ok(a) => a.dominio_dma()?,
        Err(Error::TipoIncorrecto) => aparato(u64::from(m), derechos::ESCRIBIR)?.dominio_dma()?,
        Err(e) => return Err(e),
    };
    Ok(Salida::uno(u64::from(agregar_manija(d)?)))
}

/// `AparatoDireccionFisica(aparato, memoria, desplazamiento, largo) -> dirección`.
pub fn aparato_direccion_fisica(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, m, desplazamiento, largo, ..] = argumentos(marco);
    let a = aparato(a, derechos::ESCRIBIR)?;
    let memoria = proceso_actual()?.manijas().obtener_como::<ObjetoMemoria>(manija(m)?, derechos::LEER)?;
    Ok(Salida::uno(a.direccion_fisica(&memoria, desplazamiento, largo)?))
}

/// `AparatoBusMaestro(aparato, habilitar) -> 0`.
pub fn aparato_bus_maestro(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, habilitar, ..] = argumentos(marco);
    let a = aparato(a, derechos::ESCRIBIR)?;
    let habilitar = match habilitar {
        0 => false,
        1 => true,
        _ => return Err(Error::ArgumentoInvalido),
    };
    a.bus_maestro(habilitar)?;
    Ok(Salida::NADA)
}

/// `AparatoReiniciar(aparato) -> 0`.
pub fn aparato_reiniciar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, ..] = argumentos(marco);
    let a = aparato(a, derechos::ADMINISTRAR)?;
    a.reiniciar()?;
    Ok(Salida::NADA)
}

/// `AparatoReinicioPropio(aparato, volvio) -> 0`.
pub fn aparato_reinicio_propio(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, volvio, ..] = argumentos(marco);
    let a = aparato(a, derechos::ADMINISTRAR)?;
    match volvio {
        0 => a.antes_de_reinicio_propio()?,
        1 => a.despues_de_reinicio_propio()?,
        _ => return Err(Error::ArgumentoInvalido),
    }
    Ok(Salida::NADA)
}

/// `AparatoCapacidadInterrupciones(aparato, modo) -> vectores`.
pub fn aparato_capacidad_interrupciones(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, m, ..] = argumentos(marco);
    let a = aparato(a, derechos::LEER_PROPIEDADES)?;
    Ok(Salida::uno(u64::from(a.capacidad_interrupciones(modo(m)?))))
}

/// `DominioFijar(dominio, memoria, desplazamiento, largo, permisos_opciones_capacidad,
/// *direcciones_bus) -> manija fijación`. Sin lugar para las direcciones:
/// `BuferChico` con las que hacen falta en `rdx`.
pub fn dominio_fijar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [d, m, desplazamiento, largo, empacado, destino] = argumentos(marco);
    let permisos = (empacado & 0xFF) as u32;
    let opciones = ((empacado >> 8) & 0xFF_FFFF) as u32;
    let capacidad = empacado >> 32;
    if permisos & !(mapeo::LEER | mapeo::ESCRIBIR) != 0 || permisos == 0 || opciones & !FIJAR_CONTIGUO != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let contiguo = opciones & FIJAR_CONTIGUO != 0;
    let proceso = proceso_actual()?;
    let dominio = proceso.manijas().obtener_como::<DominioDma>(manija(d)?, derechos::ESCRIBIR)?;
    // El aparato lee la memoria: el programa debe poder leerla; y lo mismo
    // para escribir.
    let mut pedidos = 0;
    if permisos & mapeo::LEER != 0 {
        pedidos |= derechos::LEER;
    }
    if permisos & mapeo::ESCRIBIR != 0 {
        pedidos |= derechos::ESCRIBIR;
    }
    let memoria = proceso.manijas().obtener_como::<ObjetoMemoria>(manija(m)?, pedidos)?;
    if largo == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let paginas = alinear_arriba(largo, PAGINA).ok_or(Error::FueraDeRango)? / PAGINA;
    let necesarias = if contiguo { 1 } else { paginas };
    if capacidad < necesarias {
        marco.rdx = necesarias;
        return Err(Error::BuferChico);
    }
    let mut iommu_permisos = 0;
    if permisos & mapeo::LEER != 0 {
        iommu_permisos |= iommu::LEER;
    }
    if permisos & mapeo::ESCRIBIR != 0 {
        iommu_permisos |= iommu::ESCRIBIR;
    }
    let (fijacion, direcciones) = dominio.fijar(&memoria, desplazamiento, largo, iommu_permisos, contiguo)?;
    // Si algo falla de aquí en más, soltar `fijacion` desmapea y suelta.
    usuario::escribir_arreglo(destino, &direcciones)?;
    let objeto: Arc<dyn Objeto> = fijacion;
    Ok(Salida::uno(u64::from(agregar_manija(objeto)?)))
}

// --- Interrupciones ------------------------------------------------------------------------

/// `InterrupcionEsperar(interrupcion, plazo) -> instante`; `rdx` = disparos
/// desde la espera anterior.
pub fn interrupcion_esperar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [i, plazo, ..] = argumentos(marco);
    let i = interrupcion(i, derechos::ESPERAR)?;
    let (instante, disparos) = i.esperar(plazo as i64)?;
    Ok(Salida::dos(instante as u64, disparos))
}

/// `InterrupcionConfirmar(interrupcion) -> 0`.
pub fn interrupcion_confirmar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [i, ..] = argumentos(marco);
    interrupcion(i, derechos::ESCRIBIR)?.confirmar()?;
    Ok(Salida::NADA)
}

/// `InterrupcionVincular(interrupcion, puerto, clave) -> 0`.
pub fn interrupcion_vincular(marco: &mut MarcoInterrupcion) -> Resultado {
    let [i, p, clave, ..] = argumentos(marco);
    let i = interrupcion(i, derechos::ESCRIBIR)?;
    let puerto = proceso_actual()?.manijas().obtener_como::<Puerto>(manija(p)?, derechos::ESCRIBIR)?;
    i.vincular(&puerto, clave)?;
    Ok(Salida::NADA)
}

/// `InterrupcionAfinidad(interrupcion, *mascara_cpus, largo) -> 0`. La máscara
/// es de bits (bit `n` = CPU `n`), `largo` en bytes.
pub fn interrupcion_afinidad(marco: &mut MarcoInterrupcion) -> Resultado {
    let [i, mascara, largo, ..] = argumentos(marco);
    let i = interrupcion(i, derechos::ESCRIBIR)?;
    let largo = a_largo(largo)?;
    if largo == 0 || largo > MAX_CPUS / 8 {
        return Err(Error::ArgumentoInvalido);
    }
    let bytes = usuario::leer_bytes(mascara, largo)?;
    let mut permitidas: Vec<bool> = Vec::new();
    permitidas.try_reserve_exact(MAX_CPUS).map_err(|_| Error::SinMemoria)?;
    permitidas.extend((0..MAX_CPUS).map(|cpu| bytes.get(cpu / 8).is_some_and(|b| b & (1 << (cpu % 8)) != 0)));
    i.afinidad(&permitidas)?;
    Ok(Salida::NADA)
}

/// `InterrupcionPlataforma(recurso, *PlataformaInterrupcion) -> manija`.
pub fn interrupcion_plataforma(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, p, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Interrupciones)?;
    let pedido: PlataformaInterrupcion = usuario::leer(p)?;
    let i = aparatos::interrupcion::plataforma(&pedido)?;
    entregar_interrupcion(i)
}

// --- Puertos, pantalla y ACPI ---------------------------------------------------------------

/// `PuertosEs(recurso, puerto_inicio, cantidad, habilitar) -> 0`.
pub fn puertos_es(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, inicio, cantidad, habilitar, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::PuertosEs)?;
    let habilitar = match habilitar {
        0 => false,
        1 => true,
        _ => return Err(Error::ArgumentoInvalido),
    };
    puertos::puertos_es(&proceso_actual()?, inicio, cantidad, habilitar)?;
    Ok(Salida::NADA)
}

/// `PantallaObtener(recurso, *InfoPantalla) -> manija memoria`.
pub fn pantalla_obtener(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, destino, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Pantalla)?;
    let (memoria, info): (Arc<ObjetoMemoria>, InfoPantalla) = pantalla::obtener()?;
    usuario::escribir(destino, &info)?;
    let objeto: Arc<dyn Objeto> = memoria;
    Ok(Salida::uno(u64::from(agregar_manija(objeto)?)))
}

/// `PantallaCambiar(recurso, memoria, desplazamiento, *InfoPantalla) -> 0`.
pub fn pantalla_cambiar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, memoria, desplazamiento, info, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Pantalla)?;
    if memoria == 0 {
        pantalla::volver_al_firmware()?;
        return Ok(Salida::NADA);
    }
    // El núcleo dibujará en ella: quien la entrega debe poder escribirla.
    let memoria = proceso_actual()?.manijas().obtener_como::<ObjetoMemoria>(manija(memoria)?, derechos::ESCRIBIR)?;
    let info: InfoPantalla = usuario::leer(info)?;
    pantalla::cambiar(&memoria, desplazamiento, &info)?;
    Ok(Salida::NADA)
}

/// `AcpiTabla(recurso, *firma4, indice, *buf, largo) -> bytes`. Si no cabe:
/// `BuferChico` con el tamaño en `rdx`.
pub fn acpi_tabla(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, firma, indice, destino, largo, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Acpi)?;
    let firma: [u8; 4] = usuario::leer(firma)?;
    let tabla = crate::acpi::tabla(firma, a_largo(indice)?).ok_or(Error::NoEncontrado)?;
    let largo = a_largo(largo)?;
    if largo < tabla.len() {
        marco.rdx = tabla.len() as u64;
        return Err(Error::BuferChico);
    }
    usuario::escribir_bytes(destino, tabla)?;
    Ok(Salida::uno(tabla.len() as u64))
}

/// `AcpiEvaluar(recurso, *ruta, largo_ruta, *argumentos, *resultado,
/// largo_resultado) -> bytes`. Argumentos y resultado en el formato de
/// `valor_acpi`; `*argumentos` = 0 es sin argumentos. Si el resultado no
/// cabe: `BuferChico` con el tamaño en `rdx`.
pub fn acpi_evaluar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, ruta, largo_ruta, argumentos_dir, destino, largo_destino] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Acpi)?;
    let largo_ruta = a_largo(largo_ruta)?;
    if largo_ruta == 0 || largo_ruta > MAX_TEXTO {
        return Err(Error::ArgumentoInvalido);
    }
    let ruta = usuario::leer_texto(ruta, largo_ruta)?;
    let argumentos_acpi = if argumentos_dir == 0 { alloc::vec![0u8; 4] } else { leer_argumentos(argumentos_dir)? };
    let resultado = crate::acpi::aml::evaluar_serializado(&ruta, &argumentos_acpi).map_err(Error::from)?;
    let largo_destino = a_largo(largo_destino)?;
    if largo_destino < resultado.len() {
        marco.rdx = resultado.len() as u64;
        return Err(Error::BuferChico);
    }
    usuario::escribir_bytes(destino, &resultado)?;
    Ok(Salida::uno(resultado.len() as u64))
}

/// Lee de usuario los argumentos serializados de `AcpiEvaluar`, recorriendo
/// el formato para saber dónde terminan.
pub(super) fn leer_argumentos(direccion: u64) -> Result<Vec<u8>, Error> {
    let mut l = LectorUsuario { direccion, bytes: Vec::new() };
    let cantidad = l.u32()?;
    if cantidad > MAX_ARGUMENTOS_ACPI {
        return Err(Error::ArgumentoInvalido);
    }
    for _ in 0..cantidad {
        l.valor(0)?;
    }
    Ok(l.bytes)
}

struct LectorUsuario {
    direccion: u64,
    bytes: Vec<u8>,
}

impl LectorUsuario {
    fn tomar(&mut self, n: usize) -> Result<(), Error> {
        let total = self.bytes.len().checked_add(n).ok_or(Error::FueraDeRango)?;
        if total > MAX_BLOQUE {
            return Err(Error::FueraDeRango);
        }
        if n == 0 {
            return Ok(());
        }
        let desde = self.direccion.checked_add(self.bytes.len() as u64).ok_or(Error::DireccionInvalida)?;
        let leidos = usuario::leer_bytes(desde, n)?;
        self.bytes.try_reserve(n).map_err(|_| Error::SinMemoria)?;
        self.bytes.extend_from_slice(&leidos);
        Ok(())
    }

    fn u32(&mut self) -> Result<u32, Error> {
        self.tomar(4)?;
        let i = self.bytes.len() - 4;
        Ok(u32::from_le_bytes([self.bytes[i], self.bytes[i + 1], self.bytes[i + 2], self.bytes[i + 3]]))
    }

    fn valor(&mut self, profundidad: u32) -> Result<(), Error> {
        if profundidad > MAX_ANIDAMIENTO_ACPI {
            return Err(Error::ArgumentoInvalido);
        }
        match self.u32()? {
            valor_acpi::NINGUNO => Ok(()),
            valor_acpi::ENTERO => self.tomar(8),
            valor_acpi::CADENA | valor_acpi::BUFER | valor_acpi::REFERENCIA => {
                let largo = usize::try_from(self.u32()?).map_err(|_| Error::FueraDeRango)?;
                self.tomar(largo)
            }
            valor_acpi::PAQUETE => {
                let elementos = self.u32()?;
                for _ in 0..elementos {
                    self.valor(profundidad + 1)?;
                }
                Ok(())
            }
            _ => Err(Error::ArgumentoInvalido),
        }
    }
}
