---
id: ctl-periferico-ccid
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/ccid
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-periferico-ccid

## Qué hace y qué promete

Lectores de tarjetas USB de clase CCID 1.1 (interfaz 0b/00/00).
- APDU corta o extendida; con lectores de TPDU, T=0 (GET RESPONSE, `6Cxx`, ENVELOPE) y T=1
  (encadenamiento, repetición, WTX, IFS, resincronización) se hacen aquí.
- ATR, PPS, parámetros, aviso de tarjeta por interrupción, abortar.
- PIN tecleado en el lector (verificar y cambiar) y órdenes propias.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Plazos.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Con PIN en el lector el PIN no pasa por el equipo: la plantilla no debe llevarlo.
- Al dormir se olvidan las sesiones: las tarjetas hay que encenderlas de nuevo.

### Lo que falta
- Nada se compiló ni se probó.
- Lectores de nivel carácter y tarjetas que no sean T=0 o T=1: `NoSoportado`.
- Lectores CCID que no declaran la clase 0x0b.

## Pruebas
Ninguna propia.
