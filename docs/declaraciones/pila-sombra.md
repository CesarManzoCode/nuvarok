---
id: pila-sombra
tipo: declaracion
capa: base
codigo: nucleo/src/cpu/pila_sombra.rs y nucleo/src/tareas/pila_sombra.rs
depende_de: [comun, cpu, memoria, tareas, avisos, seguridad, registro, opciones]
decisiones: [D-011, D-021, D-029, D-035]
errores: [E-049]
zonas_protegidas:
  - ruta: nucleo/src/cpu/pila_sombra.rs#sin_pila_sombra
    huella: ""
    motivo: "Apaga S_CET, corre código ajeno y la reanuda con RSTORSSP e INCSSPQ sobre un testigo de restauración escrito a mano: un error deja SSP en otro lugar y el siguiente ret lanza #CP en el núcleo."
  - ruta: nucleo/src/cpu/pila_sombra.rs#preparar_isst
    huella: ""
    motivo: "Testigos del supervisor de las pilas sombra de las IST: uno inválido convierte la primera NMI, fallo doble o machine check en un fallo triple."
  - ruta: nucleo/src/cpu/pila_sombra.rs#activar_en_esta_cpu
    huella: ""
    motivo: "Escribe ISST_ADDR y deja U_CET en 0 en cada CPU, también al volver de S3."
---

# pila-sombra

Pila sombra del procesador (CET shadow stack) para el núcleo y para los
hilos de usuario. Investigación base:
[I-022](../investigacion/externa/I-022.md) (partes 1 a 6).

## Qué hace y qué promete

- Se enciende solo si CPUID declara CET_SS (hoja 7.0, ECX bit 7). Si no, el
  núcleo escribe en el registro «el procesador no declara pila sombra … el
  núcleo sigue sin ella» y todo funciona igual sin ella.
- La opción de arranque `pila_sombra=no|nucleo|usuario` apaga las dos partes
  o deja solo una; sin opción (o `si`) se usan las dos. Una opción
  desconocida se avisa y se usan las dos.
- Si las mitigaciones separan las tablas de páginas ([cpu](cpu.md)), la del núcleo
  no se usa.
- **CR4.CET** se pone en `caracteristicas::activar_en_esta_cpu` si alguna
  parte está elegida (CR0.WP ya está puesto). Con S_CET y U_CET en 0 no
  cambia nada todavía.

### Núcleo (supervisor)
- Cada pila del núcleo (`memoria::zona_nucleo::reservar_pila`) trae debajo
  su pila sombra del mismo tamaño, separada por guardas:
  `[guarda][pila sombra][guarda][pila]`. La pila sombra se mapea con
  `Permisos::PILA_SOMBRA` (R/W = 0, D = 1) y nace con el testigo del
  supervisor en su última palabra (`PilaNucleo::token_sombra`).
- `PL0_SSP` apunta al testigo de la pila del hilo que corre: lo fija
  `tareas::planificador::entrar_a` en cada cambio de hilo (`fijar_pl0`).
- Cada CPU tiene su tabla ISST en sus datos por CPU (`percpu::TablaIsst`),
  con el testigo de la pila sombra de cada IST; la de NMI tiene un segundo
  testigo `MARGEN_SOMBRA_NMI` (8 KiB) más abajo, que usa una NMI anidada.
- S_CET.SH_STK_EN se enciende en cada CPU una sola vez, en
  `contexto::cambiar_primero`, al abandonar el contexto de arranque para
  correr el primer hilo: se carga la pila sombra del hilo con `RSTORSSP` y
  nunca hay una cadena de llamadas viva sin sus entradas en la pila sombra.
  El byte por CPU `pila_sombra_encendida` (`percpu::DESPL_PILA_SOMBRA`) lo
  dice al ensamblador.
- `contexto::cambiar` cambia de pila sombra: `RSTORSSP` al testigo de
  restauración del hilo siguiente, `SAVEPREVSSP` deja el del hilo que sale,
  y `ContextoNucleo.ssp` guarda dónde quedó. Un hilo nuevo nace con su pila
  sombra preparada para volver a `inicio_hilo` (`preparar_hilo`).
- `syscall`: la entrada hace `SETSSBSY` (toma el testigo de `PL0_SSP`); la
  salida por `sysret` hace `CLRSSBSY` sobre el testigo antes de volver.
  `entrar_usuario` (primer salto a usuario de un hilo) libera y vuelve a
  tomar el testigo antes de saltar a la salida común.
- `sin_pila_sombra(f)`: con interrupciones apagadas, escribe un testigo de
  restauración, apaga S_CET, corre `f` y la reanuda en el mismo punto. La
  usan los servicios de UEFI (`efi`), la entrada al invitado (`virtualizacion`) y la
  suspensión a S3 (`energia`).

### Usuario
- Cada hilo de usuario tiene `CetHilo` (`tareas::pila_sombra`): al arrancarlo
  (`Hilo::iniciar_usuario_con`) se crea una región de 1 MiB en su espacio,
  mapeada como pila sombra de usuario (`Espacio::mapear_pila_sombra`), con
  `U_CET = SH_STK_EN` y `PL3_SSP` en su tope − 8.
- El planificador guarda `U_CET` y `PL3_SSP` al sacar el hilo de la CPU y
  los repone al entrar (`guardar_de_cpu`, `cargar_en_cpu`). En modo huésped
  (avisos del anfitrión) se guardan aparte (`entrar_huesped`, `salir_huesped`).
- La región se desmapea en `preparar_muerte` (con interrupciones
  encendidas); el objeto de memoria se suelta con el hilo.
- Al armar un aviso, el núcleo escribe con `WRUSS` el testigo de aviso
  `ssp | TESTIGO_AVISO_PILA_SOMBRA` (bit 63, en `comun::llamadas`) en
  `ssp − 8` y deja `PL3_SSP` debajo. `AvisoVolver` busca hacia arriba la
  primera palabra con el bit 63, exige que valga `(dirección + 8) | bit 63`,
  la borra y repone `PL3_SSP` encima; si no lo encuentra devuelve
  `ArgumentoInvalido`.
- Un `ret` cuya dirección no coincide lanza #CP (vector 21): en usuario
  llega como excepción de usuario al programa (por `avisos` o por su canal
  de excepciones) y queda en el registro de seguridad; en el núcleo es un
  fallo del núcleo mostrado completo con el código de #CP decodificado.
- `HiloPilaSombra` (llamada 246) dice la región, el SSP y si está activa.

## Se toca libremente
Los textos del registro, el tamaño de la pila sombra de usuario y la forma
de contar pilas creadas.

## No tocar sin revisar
- `nucleo/src/cpu/pila_sombra.rs#sin_pila_sombra`: el testigo de
  restauración va en `ssp − 8` con valor `ssp | 1`; tras `RSTORSSP` queda un
  testigo de «SSP anterior» que `INCSSPQ 1` saca. Cualquier otra secuencia
  deja SSP corrido.
- `nucleo/src/cpu/pila_sombra.rs#preparar_isst` y `#activar_en_esta_cpu`:
  testigos de las IST y la dirección de la ISST.
- Zonas de otras piezas que esta toca (protegidas en sus declaraciones):
  `nucleo/src/cpu/contexto.rs#cambiar` y `#cambiar_primero` (el cambio de
  pila sombra y el único encendido de S_CET), `llamada_sistema.rs#entrada-syscall`
  (SETSSBSY y CLRSSBSY) y `entradas.rs#ensamblador-de-entradas` (el margen
  de la ISST de NMI) en [cpu](cpu.md); `nucleo/src/avisos/marco.rs` (el
  testigo de aviso) en [avisos](avisos.md).

## Dónde tener más cuidado
- Un testigo inválido en la entrega de una interrupción desde usuario o por
  IST no da #CP sino #GP en la entrega, normalmente fallo doble: los testigos
  se escriben solo en la creación de la pila.
- Encender S_CET con funciones de Rust activas (que después hagan `ret` sin
  su entrada) lanza #CP en el núcleo: solo `cambiar_primero` la enciende.
- `RDSSPQ` es un NOP sin CET: siempre se pone el registro en 0 antes.
- La sintaxis Intel de LLVM no acepta `qword ptr` en `rstorssp` ni en
  `clrssbsy`: se escribe `rstorssp [reg]`.
- Al volver de S3 los MSR de CET vienen en 0: `energia` los guarda y repone,
  y `reanudar_esta_cpu` vuelve a escribir la ISST.
- Cualquier código que cambie el `rip` de un marco de interrupción del
  núcleo (reparo de copias de usuario, depurador) usa
  `cambiar_rip_de_marco`, que también corrige la dirección de retorno
  empujada en la pila sombra; si no, el `IRET` lanza #CP. Se buscan
  **todas** las escrituras de `marco.rip`, no solo las que se ven como
  «saltar»: en el depurador también la escritura del registro `rip` por
  gdb (`G`, `P`) (E-049). Solo vale desde la propia CPU del marco, dentro de
  su propia interrupción (lee el puntero de la pila sombra de quien llama);
  sobre una copia de un marco no se usa.

## Pruebas
Sección «seguridad» de `inicio`:
- «Pila sombra del núcleo»: el núcleo lee su pila sombra dentro de una
  función y encuentra su dirección de retorno arriba (sin CET_SS: no soportado).
- «Pila sombra de usuario del hilo actual»: `HiloPilaSombra` da una región
  válida con SSP dentro y la palabra de arriba se lee.
- «#CP: un hijo pisa su dirección de retorno»: el hijo cambia la dirección
  de retorno en su pila de datos y hace `ret`; el padre recibe #CP (vector
  21, código 1 NEAR-RET) en el `ret` por el canal de excepciones, ve el
  evento `PILA_SOMBRA` del hijo en el registro de seguridad y lo continúa
  hasta que sale con 0. Sin pila sombra de usuario, el hijo sale con 7 y la
  prueba se cuenta como no soportada.
- Con `probar_fallo=pila_sombra` en las opciones de arranque, al final de
  las pruebas el núcleo pisa a propósito una dirección de retorno suya y
  debe caer a la pantalla de fallos con #CP.
