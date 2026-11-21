import { Engine, components } from '../../../packages/@dcl/ecs/src'
import { testComponentSerialization } from './assertion'

describe('Generated Raycast ProtoBuf', () => {
  it('should serialize/deserialize Raycast', () => {
    const newEngine = Engine()
    const Name = components.Name(newEngine)

    testComponentSerialization(Name, {
      value: 'CASLA'
    })

    expect(newEngine.getEntityOrNullByName('CASLA')).toBeDefined()
    expect(newEngine.getEntityOrNullByName('Boedo')).toBe(null)

    expect(newEngine.getEntityByName<string>('CASLA')).toBeDefined()
    expect(newEngine.getEntityByName<string>('Boedo')).toBe(null)
  })

  it('should look for a name in the Name component as it is defined now', () => {
    const newEngine = Engine()
    const Name = components.Name(newEngine)
    const entity = newEngine.addEntity()
    Name.create(entity, { value: 'CASLA' })
    expect(newEngine.getEntityOrNullByName('CASLA')).toBe(entity)

    newEngine.removeComponentDefinition(Name.componentId)
    expect(newEngine.getEntityOrNullByName('CASLA')).toBe(null)

    const again = components.Name(newEngine)
    expect(again).not.toBe(Name)
    again.create(entity, { value: 'Boedo' })
    expect(newEngine.getEntityOrNullByName('Boedo')).toBe(entity)
  })
})
