---
id: estadisticas
tipo: declaracion
capa: base
codigo: nucleo/src/estadisticas/, nucleo/src/llamadas/estadisticas.rs, comun/src/estadisticas.rs, usuario/biblioteca/src/estadisticas.rs, usuario/inicio/src/pruebas/estadisticas.rs
depende_de: [comun, nucleo, sinc, cpu, reloj, memoria, tareas, objetos, aparatos, energia, medicion, registro, llamadas, biblioteca, inicio]
decisiones: [D-029, D-031, D-035, D-045]
errores: [E-031, E-448]
zonas_protegidas:
  - ruta: nucleo/src/estadisticas/mod.rs#resolver
    huella: ""
    motivo: "Ningún recorrido ni hoja del árbol toma un candado con espera: lo que está bajo candado se pide con `try_lock` o con las variantes `*_sin_esperar` y, si está tomado, da `DebeEsperar`. Una hoja que espere un candado puede trabar al núcleo (o a una interrupción) mientras un programa lee estadísticas."
  - ruta: comun/src/estadisticas.rs#formato
    huella: ""
    motivo: "El formato de los valores y de la lista de hijos lo escribe el núcleo y lo lee la biblioteca de usuario; cambiarlo rompe a los programas que ya leen el árbol."
---

# estadisticas

Árbol de nodos con nombre que reúne lo que el núcleo ya mide y lo entrega a los
programas con dos llamadas. Investigación base: [I-025](../investigacion/externa/I-025.md).
Se construye según [D-029](../decisiones/D-029.md) y [D-045](../decisiones/D-045.md),
sin copiar nada de otros sistemas ([D-011](../decisiones/D-011.md)); nada propio de Linux
([D-031](../decisiones/D-031.md)). Todo fallo vuelve completo al programa
([D-035](../decisiones/D-035.md)).

## Qué hace y qué promete

### Llamadas y recurso
- `EstadisticasListar` (256): `(recurso, *ruta, largo_ruta, *buf, largo) -> bytes`; `rdx` = cantidad de hijos.
  Escribe la lista de hijos del nodo `ruta`.
- `EstadisticasLeer` (257): igual, pero escribe el valor del nodo; `rdx` no dice nada.
- Las dos exigen un recurso `TipoRecurso::Estadisticas` (16) o el raíz, antes de leer nada de usuario.
- La ruta son nombres separados por `/`, sin `/` al principio ni al final; la vacía es la raíz. Hasta 256 bytes,
  8 segmentos y 64 bytes por segmento: si no, `ArgumentoInvalido`. Un nodo que no existe es `NoEncontrado`.
- Si la respuesta no cabe: `BuferChico` con los bytes necesarios en `rdx` (se escribe antes del primer `?`, E-024).
  Una respuesta de más de 256 KiB es `FueraDeRango`. La respuesta se arma primero
  en 1 KiB y solo si no cabe se arma otra vez con el tamaño entero (2026-12-23:
  está escrito, sin probar en la máquina real).
- Si algo bajo candado está tomado, `DebeEsperar`: la biblioteca repite la llamada.

### Formato (`comun::estadisticas`)
- Valor: un byte de tipo (0 nada, 1 entero, 2 texto, 3 lista) y su contenido: entero `i64` en orden de la máquina
  (little-endian), texto con largo `u32` y bytes UTF-8, lista con cantidad `u32` y sus valores. Los contadores sin signo
  llegan como `i64`, saturando en `i64::MAX`. Profundidad máxima 4.
- Lista de hijos: por cada hijo, un byte de banderas (1 tiene valor, 2 tiene hijos), un byte de largo y el nombre.
- `Escritor` cuenta los bytes necesarios aunque no quepan, y `Lector` decodifica; ninguno reserva memoria.

### Árbol (`nucleo/src/estadisticas/`)
Cada hoja es una función que mira el contador en el momento de leer; no hay copias que se desactualicen.
Los nodos de arriba son fijos; `cpu`, `procesos`, `grupos`, `aparatos`, `cpu/<n>/reposo` y `traza/cpu` se enumeran al
listar, a partir de lo que existe en ese momento.
- `sistema/`: `tiempo_encendido_ns`, `version_interfaz`, `cpus`, `cpus_en_linea`, `procesos`, `hilos`, `llamadas`,
  `arranque_cargador_ns`, `arranque_nucleo_ns`.
- `cpu` (valor: cantidad) `/<n>/`: `apic`, `en_linea`, `frecuencia_mhz`, tiempos (`tiempo_usuario_ns` cuenta también el
  del huésped, igual que `MedicionesCpu`; `tiempo_huesped_ns`, `tiempo_nucleo_ns`, `tiempo_inactivo_ns`,
  `tiempo_interrupciones_ns`), contadores (`cambios_contexto`, `interrupciones`, `llamadas`, `fallos_pagina`, `ipis`,
  `vaciados_tlb`), `hilos_listos`, `utilizacion` (0..1024), `latencia_ns` (lista: p50, p90, p99, máximo), partes por mil
  (`ocupacion_pm`, `usuario_pm`, `nucleo_pm`, `interrupcion_pm`), `por_segundo/*`, `estado_c`, `rendimiento_pedido` y
  `reposo/<i>/{tipo, latencia_ns, entradas, tiempo_ns, intercepciones}`.
- `planificador/`: `cambios`, `hilos_listos`, `latencia_maxima_ns`, `utilizacion` (lista por CPU).
- `memoria/`: `total`, `libre`, `nucleo`, `tablas_paginas`, `recuperable`, `tamano_pagina`, `listas_cpu`,
  `zonas/{dma32,normal}/{libre,total}`, `emergencia/{actual,objetivo}`, `paginas/<estado>` (en páginas), `presion/*`,
  `respaldo/`: `respaldos`, `ranuras`, `ocupadas` (sumas de los que existen), `guardando`, `cargando` (en vuelo),
  `guardadas`, `cargadas`, `soltadas`, `fallos_guardar`, `fallos_cargar` (sumas de los que existen: bajan al irse uno),
  `canceladas` (tocadas mientras se guardaban), `perdidas` (por la muerte de un respaldo) y `politica/<campo>`; en
  páginas, y `DebeEsperar` si la central está tomada.
- `procesos` (valor: cantidad) `/<id>/`: `nombre`, `terminado`, `iniciado`, `del_nucleo`, `codigo_salida`, `grupo`,
  `tiempo_usuario_ns`, `tiempo_nucleo_ns`, `fallos_pagina`, `manijas` y `hilos` (valor: cantidad) `/<id>/`:
  `nombre`, `del_nucleo`, `estado`, `estado_nombre`, `cpu`, tiempos, `cambios_contexto`, `clase`, `prioridad`.
- `grupos/<id>/`: `padre`, `terminado`, `procesos`, `hilos`, `manijas`, `memoria`, `memoria_maxima`, `memoria_guardada` (bytes en un respaldo),
  `limite_memoria_blando`, `limite_memoria_duro` (sin límite = `i64::MAX`), `tiempo_cpu_ns`, `limitaciones_cpu`.
- `aparatos` (valor: cantidad) `/<segmento:bus:dispositivo.función>/`: `fabricante`, `aparato`, `clase`, `subclase`,
  `interfaz`, `revision`, `subsistema_fabricante`, `subsistema`, `padre` (ruta del puente), `buses` (secundario y subordinado),
  `linea` (del IOAPIC), `bars` (cuatro números por BAR: tipo, dirección, bytes, precargable), `cabecera` (sus 64 bytes en 16
  palabras, leídos al momento; de `subsistema_fabricante` a aquí, [E-448](../errores/E-448.md), 2026-12-29, sin compilar ni probar), `grupo`, `es_puente`, `del_sistema`, `vectores_msi`, `vectores_msix`, `entregado`, `retirado`,
  `interrupciones`, `fallos_dma`.
- `interrupciones/`: `atendidas`, `vectores_usuario`, `ranuras_ocupadas` (lista por CPU), `sci`.
- `energia/`: `control_frecuencia`, `frecuencia_{minima,nominal,maxima}_mhz`, `politica/{modo,valor,preferencia}`,
  `temperatura_mc` y `temperatura_edad_ns` (la última lectura que ya hizo el núcleo; sin lectura, sin valor).
- `traza/`: `categorias_activas`, `eventos_por_cpu`, `bytes_por_evento`, `cpu/<n>/{con_anillo, escritos, leidos, pisados}`.
- `registro/`: `entradas`, `perdidos` (entradas que el anillo descartó al hacer sitio), `bytes_usados`, `capacidad`,
  `previo_bytes`, `persistente`.

### Sin candados que esperen
- Las hojas leen atómicos o piden con `try_lock`/`intentar_leer`: `Hilo::info_sin_esperar`, `Proceso::info_sin_esperar`,
  `Proceso::hilos_sin_esperar`, `Grupo::hijos_sin_esperar`, `Grupo::procesos_sin_esperar`,
  `TablaManijas::cantidad_sin_esperar`, `tareas::grupos_sin_esperar`, `tareas::procesos_sin_esperar`,
  `memoria::estadisticas_sin_esperar`, `Funcion::entrega_sin_esperar`.
- Para copiar una lista bajo candado se mide, se reserva fuera del candado y se vuelve a tomar solo para copiar.
- Lo que hoy no se expone, porque exige candados largos o consultas al firmware: memoria residente de un proceso,
  bytes en uso del montón, temperatura en vivo y `energia::info()` (toca AML).

### Biblioteca de usuario (`biblioteca::estadisticas`)
Métodos de `Recurso`: `estadisticas_listar(ruta)`, `estadisticas_leer(ruta)` (`Valor`: `Nada`, `Entero`, `Texto`,
`Lista`), `estadisticas_leer_natural`, `estadisticas_leer_entero` y `estadisticas_recorrer(ruta, visitar)`, que
recorre en profundidad y cuenta nodos, valores y nodos desaparecidos a mitad del recorrido. Repite hasta 256 veces ante
`DebeEsperar` (cediendo el procesador) y agranda el búfer ante `BuferChico`. En `llamada`: `estadisticas_listar` y
`estadisticas_leer` crudas.

## Se toca libremente
- Agregar hojas o ramas nuevas en `arbol.rs` y enumeraciones en `dinamicos.rs`, siempre sin candados con espera.
- Los nombres de los nodos que no estén aquí prometidos, y el texto de las pruebas.

## No tocar sin revisar
- `nucleo/src/estadisticas/mod.rs#resolver`: ver el motivo en la cabecera.
- `comun/src/estadisticas.rs#formato`: lo leen los programas.

## Dónde tener más cuidado
- Una hoja nueva que tome `.lock()` rompe la promesa principal; usar `try_lock` y dar `DebeEsperar`.
- El manejador lee los argumentos antes de poner `rdx` en 0: en la entrada `rdx` es el tercer argumento (E-031, E-024).
- Un contador sin signo que no cabe en `i64` se entrega saturado.
- Procesos, hilos y grupos que terminan durante un recorrido dan `NoEncontrado` al pedirlos: el recorrido los cuenta como desaparecidos.
- Los valores de nodos distintos no se leen en el mismo instante; no suman exacto.

## Pruebas
Sección `estadísticas del núcleo` de `inicio` (ver [inicio](inicio.md)): recorre el árbol completo y muestra una parte;
compara con `MedicionesSistema` (CPU, memoria total y tiempos de arranque exactos; el resto con tolerancia),
`MedicionesCpu` (APIC igual y cada contador entre dos lecturas del árbol) y `HiloInfo`/`ProcesoInfo` (hilo actual y uno nuevo:
estado, clase, prioridad, cambios de contexto); comprueba que dos lecturas separadas dan valores nuevos y los errores
(ruta inexistente, ruta mal formada, recurso de otra parte, manija que no es recurso, búfer chico).
